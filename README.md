# libs — librerías en incubación

Repositorio para código **complejo, independiente de la capa del kernel y
reutilizable** que conviene desarrollar y testear aislado antes de decidir si
se promociona a [`kavrion/kernel-libs`](https://github.com/kavrion/kernel-libs)
o a un repositorio propio.

Este repo es el vivero; la biblioteca estable vive en `kernel-libs`. La
promoción se hace cuando la API madura y el código deja de cambiar con el
kernel.

Reglas:

- Una carpeta por librería: `<dominio>-<concepto>/` (por ejemplo `ext4-ro`,
  `9p-codec`, `acpi-aml`, `virtio-queue`).
- `Cargo.toml` propio, `src/lib.rs`, `README.md` en español,
  `GPL-3.0-or-later OR LicenseRef-Kavrion-Commercial`.
- `no_std` fuera de tests; `std` permitido en tests host.
- Sin dependencias de `kernel`, `kernel-core` ni hardware. Como mucho
  `kernel-abi` si es un contrato compartido.
- Tests host obligatorios; fuzzing cuando aplique.
- Puede usarse standalone o como miembro del workspace del kernel en
  `libs/<nombre>`; al estabilizarse se decide su promoción.
- No se considera API pública ni se publica todavía.

Candidatos:

| Librería | Uso | Estado |
|---|---|---|
| `ext4-ro` | parser ext4 read-only y escritura acotada sin journal para rootfs Arch (F3) | implementado, host-testeado e integrado en `kernel-fs` |
| `free-list-alloc` | allocator de bins por tamaño sobre arena estática para el heap del stub UEFI/kernel | implementado, host-testeado e integrado en el stub (arena de 512 MiB) |
| `kma` | parser/validador de módulos Kavrion | promovido a `kavrion/kernel-libs/kma` (38 tests; cargador KMA-M0..M3 en `kernel-core`) |
| `9p-codec` | protocolo 9p/virtio-fs | pendiente |
| `acpi-aml` | AML/namespace de ACPI | pendiente |
| `virtio-queue` | geometría/validación de virtqueues | pendiente |

No meter aquí ensamblador, entrada de syscalls/IRQ, paging core ni el frame
allocator; eso se queda en `kernel-core`. La lógica pura y testeable sí puede
vivir aquí, como el heap free-list que usa el stub.

## Licencia

Doble licencia: GPL-3.0-or-later o licencia comercial Kavrion - X - Xscriptor.
Ver [`LICENSE`](LICENSE), [`LICENSE-GPL-3.0`](LICENSE-GPL-3.0),
[`COMMERCIAL.md`](COMMERCIAL.md) y [`NOTICE`](NOTICE).
