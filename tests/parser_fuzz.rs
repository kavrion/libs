//! Deterministic mutation fuzzing for pure parsers used by the kernel.

use kernel_libs::cpio::{CpioArchive, CpioBuilder};
use kernel_libs::elf::{Elf64Header, ProgramHeader};
use kernel_libs::pe::PeImage;
use kernel_libs::term::Terminal;

fn next(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn random_bytes(state: &mut u64, max_len: usize) -> Vec<u8> {
    let len = (next(state) as usize) % (max_len + 1);
    let mut bytes = vec![0u8; len];
    for byte in &mut bytes {
        *byte = next(state) as u8;
    }
    bytes
}

fn mutate(state: &mut u64, seed: &[u8]) -> Vec<u8> {
    let mut bytes = seed.to_vec();
    let mutations = 1 + (next(state) as usize) % 8;
    for _ in 0..mutations {
        if bytes.is_empty() {
            bytes.push(next(state) as u8);
            continue;
        }
        match next(state) % 4 {
            0 => {
                let index = (next(state) as usize) % bytes.len();
                bytes[index] ^= (next(state) as u8).max(1);
            }
            1 => {
                let index = (next(state) as usize) % bytes.len();
                bytes[index] = next(state) as u8;
            }
            2 => bytes.truncate((next(state) as usize) % bytes.len()),
            _ => bytes.push(next(state) as u8),
        }
    }
    bytes
}

fn exercise_elf(bytes: &[u8]) {
    if let Ok(header) = Elf64Header::parse(bytes) {
        let _ = header.validate();
        let _ = header.validate_image(bytes);
        if let Ok(headers) = header.program_headers(bytes) {
            for entry in headers.take(64) {
                let _ = entry;
            }
        }
        for index in 0..usize::from(header.e_phnum).min(8) {
            let _ = header.program_header(bytes, index);
        }
    }
    let _ = ProgramHeader::parse_at(bytes, 0);
}

#[test]
fn parser_fuzz_does_not_panic_on_random_or_mutated_inputs() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut builder = CpioBuilder::new();
    builder.add_dir("bin").expect("dir");
    builder
        .add_file("bin/init", 0o100755, b"hello-fuzz")
        .expect("file");
    builder.add_symlink("bin/init-link", "init").expect("link");
    let cpio = builder.finish();

    for iteration in 0..3000 {
        let random = random_bytes(&mut state, 512);
        let _ = CpioArchive::parse(&random);
        exercise_elf(&random);
        let _ = PeImage::parse(&random);

        let mutated = mutate(&mut state, &cpio);
        let _ = CpioArchive::parse(&mutated);
        exercise_elf(&mutated);
        let _ = PeImage::parse(&mutated);

        let text = String::from_utf8_lossy(&random);
        let _ = kernel_libs::text::parse_u64(&text);
        let mut term = Terminal::new(4, 16, 8).expect("terminal");
        term.write_str(&text);

        if iteration % 64 == 0 {
            let mut prefix = vec![0x7f, b'E', b'L', b'F'];
            prefix.extend_from_slice(&random);
            exercise_elf(&prefix);
        }
    }
}
