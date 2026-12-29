# 6. Módulo `pe` y contrato KBI

## 6.1 Formato y uso

`pe` lee una imagen PE/COFF **ya cargada en memoria**, como el rango que el
stub UEFI obtiene de `LoadedImage`. A diferencia de un lector de fichero, no
usa `PointerToRawData`: las secciones están mapeadas en
`image_base + VirtualAddress`, y el offset devuelto es relativo al inicio del
slice cargado. Soporta optional header PE32 (`0x10b`) y PE32+ (`0x20b`); el
stub x86_64 usa PE32+.

El campo de nombre de una sección PE mide ocho bytes. El contrato del Kavrion
Boot Image (KBI) llama `.kavrion.initrd` a la sección lógica, pero la imagen
solo puede guardar `.kavrion`; `KAVRION_INITRD_SECTION` expone ese nombre y el
stub busca exactamente esos ocho bytes. `objcopy` trunca el nombre al añadir
la sección.

## 6.2 Parseo y validación

`PeImage::parse` lee campo a campo, sin casts ni suposiciones de alineación:

- DOS: `e_magic == MZ` y `e_lfanew` dentro del slice;
- PE: firma `PE\0\0`, `Machine`, `NumberOfSections`, `SizeOfOptionalHeader`;
- optional header: magia PE32/PE32+, tamaño mínimo (96/112 bytes),
  `ImageBase` (u32/u64), `SectionAlignment`, `FileAlignment` y
  `SizeOfImage`; las dos alineaciones deben ser potencias de dos;
- tabla de secciones: `SizeOfOptionalHeader` y `NumberOfSections * 40`
  deben caber en el slice.

`SectionHeader` expone el nombre crudo de ocho bytes, `VirtualSize`,
`VirtualAddress`, `SizeOfRawData`, `PointerToRawData` y `Characteristics`.
`size()` usa `VirtualSize` y cae a `SizeOfRawData` si el primero es cero.

## 6.3 Búsqueda de sección

`find_section(name)` exige un nombre de 1 a 8 bytes y compara el campo con
cola de ceros (`.text` casa con `.text\0\0\0`). Devuelve:

```text
SectionRange { rva, offset, size }
```

donde `offset` es la distancia desde el inicio del slice (la base de carga),
`size` es el tamaño de contenido y `rva == offset` en una imagen mapeada. El
rango se rechaza si `RVA + size` desborda, supera `SizeOfImage` o supera el
slice recibido. La búsqueda solo valida el rango de la sección que devuelve; la
tabla completa ya se comprobó en `parse`.

## 6.4 Errores

| Variante | Causa |
|---|---|
| `Truncated { offset, needed, found }` | Falta una cabecera o el optional header dentro del slice. |
| `BadDosMagic` / `BadPeSignature` | No empieza por `MZ` o falta `PE\0\0` en `e_lfanew`. |
| `OptionalHeaderTooSmall { size, minimum }` | El optional header no llega a los campos requeridos. |
| `BadOptionalHeaderMagic(u16)` | Magia distinta de PE32/PE32+. |
| `BadSectionAlignment` / `BadFileAlignment` | Alineación cero o no potencia de dos. |
| `SectionTableOutOfBounds { needed, found }` | La tabla de secciones no cabe. |
| `SectionIndexOutOfRange { index, count }` | Índice fuera de la tabla. |
| `Overflow` | Desbordamiento en una suma o conversión a `usize`. |
| `SectionOutOfBounds { index, end, image_len }` | La sección sale de `SizeOfImage` o del slice. |
| `InvalidName { len }` | Nombre vacío o de más de ocho bytes. |
| `SectionNotFound` | Ninguna sección casa con el nombre. |

## 6.5 Contrato del Kavrion Boot Image

Un KBI es el PE del kernel (el mismo `BOOTX64.EFI`) con una sección
`.kavrion.initrd` que contiene el initramfs `newc`. El stub UEFI:

1. obtiene base y tamaño de `LoadedImage`;
2. parsea el PE y busca `.kavrion`;
3. si existe y no está vacía, copia los bytes a un `Vec` antes de
   `ExitBootServices` y registra `initrd: embedded size=<n>`;
4. si no existe, cae a `EFI\BOOT\initramfs.cpio` y registra
   `initrd: file size=<n>`; si tampoco hay fichero, `initrd: read error`.

El kernel recibe el `Vec` como `BootInfo.initrd` y registra
`kernel: initrd len=<n>`, así que el arranque no depende de que el firmware
mantenga mapeada la imagen después del handoff. La copia duplica el initramfs
durante el arranque (sección mapeada + `Vec`): con el heap de 512 MiB del stub
(`HEAP_SIZE`) y el fixture de ~21 MiB cabe, pero un cpio mayor exige subir `HEAP_SIZE` o
evitar la copia.

El comando de construcción recomendado (equivalente a
`repos/tests/qemu/build-kbi.sh`) es:

```sh
objcopy \
  --add-section .kavrion.initrd=initramfs.cpio \
  --set-section-flags .kavrion.initrd=alloc,load,readonly,data \
  --change-section-vma .kavrion.initrd=<ImageBase + align_up(SizeOfImage, SectionAlignment)> \
  esp/EFI/BOOT/BOOTX64.EFI /tmp/kbi.efi
```

`--change-section-vma` es obligatorio: sin él, GNU objcopy coloca la sección
en una VMA por debajo de la base (por ejemplo `0xc0000000`) y no actualiza
`SizeOfImage`, con lo que el cargador UEFI no la mapea. Con la VMA explícita,
objcopy reordena la sección al final, actualiza `SizeOfImage` y conserva
`Subsystem = EFI application`. Los flags `alloc,load,readonly,data` producen
`CONTENTS, ALLOC, LOAD, READONLY, DATA`. La sección no necesita una VMA
concreta más allá de estar alineada a `SectionAlignment` y cubierta por
`SizeOfImage`.

Volver al índice: [`tecnica.md`](../tecnica.md).
