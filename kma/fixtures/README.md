# Fixtures KMA-M1

`demo.kmod` es el módulo de demostración que el kernel embebe para el smoke
KMA-M0. Es un ELF64 `ET_REL` de x86_64 que pasa el parser de `repos/libs/kma` y tiene:

- `.kma.meta` v1 con ABI 1.0, nombre `kma-demo` y `vermagic = 0x4b4d4130`;
- `.kma.signature` de 80 B (Ed25519 real sobre el digest canónico);
- `.text`, `.rodata`, `.data` y `.bss`;
- un único símbolo global `kma_module` de 40 B con el layout `KmaModule`
  descrito en `kernel-core/docs/tecnica/05-kma-m0.md`;
- tres relocaciones `R_X86_64_64` locales en `.data` (init, exit y nombre);
- cero imports.

## Regenerar

```sh
./repos/libs/kma/fixtures/regenerate.sh
```

Requiere `cc`, `objcopy` y `python3`. El script compila con
`-fno-pic -fno-pie -mcmodel=kernel`, elimina `.comment`, `.note.GNU-stack`,
`.note.gnu.property` y `.eh_frame`, añade `.kma.meta` y `.kma.signature` con
`objcopy`, fija las alineaciones que el parser exige y escribe `demo.kmod`.

`make_meta.py` genera la cabecera de 100 B y usa el SHA-256 del objeto como
`build_id`. El binario resultante no pretende ser idéntico entre versiones de
compilador; el fixture commiteado es el que prueba el workspace.

## Contrato del demo

```c
struct kma_module {
    int (*init)(const struct kma_context *ctx);
    void (*exit)(void);
    const char *name;
    unsigned long name_len;
    unsigned short abi_major;
    unsigned short abi_minor;
    unsigned int flags;
};
```

`init` ignora el contexto y devuelve `0x4b4d41` (magia KMA-M0); `exit` no hace
nada. El cargador del kernel (`kernel-core/src/kma/mod.rs`) mapea las secciones en
una ventana propia, aplica las relocaciones, pasa a W^X, llama a `init`, exige
la magia, llama a `exit` y libera la ventana.

## Verificación

```sh
cargo test -p kma --test fixture --offline
```

El test comprueba el parseo completo, el símbolo `kma_module`, la tabla de
símbolos sin imports y la resolución de las tres relocaciones contra el layout
de ventana del cargador.

## Firma KMA-M1

`demo.kmod` y `demo-bad.kmod` van firmados con la clave de desarrollo del
keyring del kernel. Tras `regenerate.sh`, `cargo xtask kma-sign demo.kmod`
recalcula el digest canónico y escribe la firma Ed25519 y el `key_id`
(`SHA-512(pubkey)[..16]`). `demo-bad.kmod` es una copia con un byte de `.text`
alterado y debe ser rechazada por el cargador.
