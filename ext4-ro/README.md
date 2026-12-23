# ext4-ro

Lector ext4 para el kernel Kavrion con **soporte de escritura acotado
(fase 2)**. Vive en `libs/` y es miembro del workspace raíz
(`members = [..., "libs/ext4-ro"]`) para compilar y testear junto al kernel; no
depende del kernel, de `kernel-core` ni de hardware, y no usa crates externos.

- `no_std` con `alloc` fuera de tests.
- Sin `unsafe`: `#![forbid(unsafe_code)]`.
- Errores tipados; sin `unwrap`/`expect`/`todo!` fuera de tests.
- El camino de lectura funciona con `BlockDevice`; el de escritura exige
  `WritableBlockDevice`.
- Tests de host con `std`, incluida la creación de imágenes reales con
  `mkfs.ext4` y la verificacion con `e2fsck -fn`.
- Sin journal: no se replica ni se escriben transacciones. Las imagenes con
  `INCOMPAT_RECOVER` o estado sucio/error se rechazan al montar; las
  mutaciones ordenan datos antes que metadatos y terminan con `barrier()`
  (ver `docs/phase2.md`).

## Uso

Lectura:

```rust
use ext4_ro::Ext4;

let mut fs = Ext4::mount(device)?;
let inode = fs.stat("/etc/os-release")?;
let data = fs.read_file("/etc/os-release")?;
let entries = fs.readdir("/")?;
let root_entries = fs.readdir_inode(2)?;
```

Escritura: el dispositivo debe implementar `WritableBlockDevice`
(`write_blocks` y, opcionalmente, `barrier`). Todas las operaciones de mutacion
devuelven `WriteError`.

```rust
use ext4_ro::{CreateOptions, Ext4};

let mut fs = Ext4::mount(device)?; // device: WritableBlockDevice
let options = CreateOptions {
    mode: 0o644,
    uid: 0,
    gid: 0,
    time: 1_700_000_000,
};

let inode = fs.create_file_with_data("/etc/app.conf", &options, b"x=1\n")?;
fs.mkdir("/var/lib/app", &options)?;
fs.symlink("/etc/app.conf", "app.conf", &options)?;
fs.hardlink("/var/lib/app/current", "/var/lib/app/backup", options.time)?;
fs.rename("/var/lib/app/tmp", "/var/lib/app/current", options.time)?;
fs.truncate("/var/log/app.log", 0, options.time)?;
fs.unlink("/var/lib/app/backup", options.time)?;
fs.rmdir("/var/lib/app/old", options.time)?;
fs.flush()?;
```

Atajos de creacion:

```rust
let empty = fs.create_file("/nuevo.txt", &options)?;
fs.write_file_data(empty.ino, b"hola\n", options.time)?;
```

## API publica

| Elemento | Descripcion |
|---|---|
| `BlockDevice` | `block_size()` y `read_blocks(first, buf)` |
| `WritableBlockDevice` | Anade `write_blocks(first, buf)` y `barrier()` (no-op por defecto) |
| `Ext4::mount(device)` | Valida superbloque y tabla de descriptores |
| `Ext4::superblock()` | Geometria, label, UUID, features y contadores libres |
| `Ext4::inode(ino)` | Inodo validado por numero |
| `Ext4::lookup(dir_ino, name)` | Busqueda de un componente |
| `Ext4::stat(path)` / `lstat(path)` | Metadatos siguiendo o no el ultimo symlink |
| `Ext4::readdir(path)` | Entradas con nombre y `FileType` |
| `Ext4::readdir_inode(ino)` | Lista un directorio por numero de inodo sin recorrer la ruta; `readdir(path)` delega en el |
| `Ext4::for_each_entry_in(ino, visit)` | Recorre un directorio en streaming por bloques con nombre prestado `&[u8]`, sin asignar un `Vec<u8>` por entrada; `visit(inode, file_type, name)` |
| `Ext4::readlink(path)` | Destino de un symlink |
| `Ext4::read_file(path)` / `read_file_into(path, buf)` | Archivo completo |
| `Ext4::read_at(inode, offset, buf)` | Lectura por bloques |
| `CreateOptions` | `mode`, `uid`, `gid` y `time` para inodos nuevos |
| `Ext4::create_file(path, options)` | Crea un fichero regular vacio |
| `Ext4::create_file_with_data(path, options, data)` | Crea y escribe datos iniciales (multi-extent) |
| `Ext4::create_file_at(parent_ino, name, options)` | Crea un fichero vacio en un directorio por inodo, sin resolver ruta |
| `Ext4::create_file_with_data_at(parent_ino, name, options, data)` | Igual con datos iniciales |
| `Ext4::write_file_data(ino, data, time)` | Escribe en un fichero nuevo aun vacio |
| `Ext4::write_file_at(ino, offset, data, time)` | Escribe in-place por rango (solo bloques tocados; asigna huecos/cola, reserva runs contiguos de 256 bloques para appends pequeños y reconstruye el mapa solo si hace falta) |
| `Ext4::mkdir(path, options)` | Crea un directorio con `.` y `..`, actualiza enlaces del padre y `used_dirs` |
| `Ext4::mkdir_at(parent_ino, name, options)` | Igual dentro de un directorio por inodo |
| `Ext4::symlink(path, target, options)` | Symlink rapido (<=60 bytes) o lento con bloques |
| `Ext4::symlink_at(parent_ino, name, target, options)` | Igual dentro de un directorio por inodo |
| `Ext4::hardlink(existing, new_path, time)` | Enlace duro a un inodo no-directorio |
| `Ext4::hardlink_at(source_ino, new_parent_ino, name, time)` | Igual por inodo origen y directorio destino |
| `Ext4::unlink(path, time)` | Borra una entrada; libera inodo y bloques al llegar a 0 enlaces |
| `Ext4::unlink_at(parent_ino, name, time)` | Igual dentro de un directorio por inodo |
| `Ext4::rmdir(path, time)` | Borra un directorio vacio y actualiza el padre |
| `Ext4::rmdir_at(parent_ino, name, time)` | Igual dentro de un directorio por inodo |
| `Ext4::rename(old, new, time)` | Renombra en el mismo directorio o entre directorios; reemplaza destino |
| `Ext4::rename_at(old_parent, old_name, new_parent, new_name, time)` | Igual entre directorios identificados por inodo |
| `Ext4::readlink_ino(ino)` | Lee el destino de un symlink por inodo |
| `Ext4::truncate(path, size, time)` | Cambia el tamano siguiendo el symlink final |
| `Ext4::set_len(ino, size, time)` | Cambia el tamano por numero de inodo |
| `Ext4::allocate_block()` / `allocate_blocks(count)` | Reserva bloques contiguos en un grupo |
| `Ext4::free_block(block)` / `free_blocks(first, count)` | Libera un run reservado |
| `Ext4::allocate_inode()` / `free_inode(ino)` | Reserva/libera el bit de inodo |
| `Ext4::set_inode_mode(ino, mode, time)` | Persiste `mode`/`ctime` en la tabla de inodos |
| `Ext4::set_inode_owner(ino, uid, gid, time)` | Persiste `uid`/`gid`/`ctime` |
| `Ext4::set_inode_times(ino, atime, mtime, time)` | Persiste tiempos con `None` = `UTIME_OMIT` |
| `Ext4::get_xattr` / `set_xattr` / `list_xattrs` / `remove_xattr` | Xattrs persistentes en ibody o bloque externo (`user.`/`trusted.`/`security.`/ACL) |
| `Ext4::mknod_at` / `mknod` | Crea FIFO/char/block/socket/regular vacio; `i_block[0]` guarda el `dev_t` |
| `Inode::device_number` / `encode_device` / `decode_device` | Numero de dispositivo ext4 en `i_block[0]` |
| `Ext4::flush()` | Ejecuta `barrier()` en el dispositivo |
| `Ext4::release_all_append_reservations()` | Libera bloques reservados sin mapear de appends secuenciales (lo llama el adaptador al desmontar) |
| `Error` | Errores tipados del camino de lectura (`NotFound`, `Corrupted`, ...) |
| `WriteError` | `Filesystem(Error)`, `NoSpace`, `AlreadyExists`, `FileTooLarge`, `NotEmpty`, `IsADirectory`, `TooManyLinks`, `InvalidRename` |

Las APIs de solo lectura siguen devolviendo `ext4_ro::Error`; las de escritura
devuelven `ext4_ro::WriteError`, que envuelve `Error` para los fallos de
metadata/I/O y anade los casos de namespace. Asi el adaptador read-only del
kernel no necesita cambios de compilacion.

`rename` reemplaza un destino existente: si es un fichero se descuenta su
`i_links_count` y se libera al llegar a cero; si es un directorio debe estar
vacio y se libera junto con su bloque. Renombrar un nombre sobre otro enlace
duro del mismo inodo es un no-op correcto.

Las variantes `*_at` reciben el inodo padre (y el inodo origen en
`hardlink_at`) en lugar de una ruta: validan el nombre del hijo, evitan
`resolve_path` y las busquedas repetidas del padre y mantienen los mismos
errores tipados (`AlreadyExists`, `NotFound`, `IsADirectory`,
`NotADirectory`, `NotEmpty`, `InvalidName`). `readlink_ino` evita resolver la
ruta para leer un symlink. `Ext4::inode` reutiliza el ultimo bloque de tabla de
inodos leido y `update_inode` omite la escritura cuando el cierre no cambia
ningun campo (por ejemplo dos actualizaciones de timestamp en el mismo
segundo).

## Modulos

| Archivo | Responsabilidad |
|---|---|
| `src/lib.rs` | API publica, errores, montaje y lectura/escritura de bloques |
| `src/device.rs` | Traits `BlockDevice`/`WritableBlockDevice`, rangos y `BlockSource` |
| `src/superblock.rs` | Superbloque, features, estado, geometria y codificacion |
| `src/group.rs` | Descriptores de grupo de 32/64 bytes, CRC16 y codificacion |
| `src/inode.rs` | Inodo, tipos, mapa legacy y codificacion de campos |
| `src/extent.rs` | Arbol de extents: lectura, runs y serializacion de hojas/raiz |
| `src/dir.rs` | `ext4_dir_entry_2`: lookup, readdir, insercion, borrado y parcheo |
| `src/path.rs` | Resolucion de rutas, symlinks y lectura de archivos |
| `src/checksum.rs` | CRC32c, CRC16 y checksums de superbloque/GDT/inodo/bitmap/dir |
| `src/bitmap.rs` | Reserva/liberacion de bloques e inodos con contabilidad |
| `src/metadata.rs` | Write-back de superbloque, GDT, bitmaps, inodos y `used_dirs` |
| `src/layout.rs` | Runs multi-extent, arbol de extents multinivel, reservas de append, commits y liberacion |
| `src/write.rs` | `CreateOptions`, creacion de ficheros y crecimiento de directorios |
| `src/write_at.rs` | `write_file_at` in-place por inodo/rango y bloques parciales |
| `src/mutate.rs` | `mkdir`, `symlink`, `hardlink`, `unlink`, `rmdir` |
| `src/rename.rs` | `rename` con reemplazo, ciclos y enlaces de directorios |
| `src/xattr.rs` | Xattrs ibody/bloque externo, checksums, `e_hash` y flags |
| `src/special.rs` | Creacion de nodos especiales y regulares vacios |
| `src/htree.rs` | Conversion segura de directorios `INDEX_FL` de profundidad 0 |
| `src/truncate.rs` | `truncate`/`set_len` con liberacion y zero-fill |
| `src/tests/` | Tests sinteticos (superbloque, grupo, inodo, extents, dir, bitmap, checksum) |
| `tests/` | Tests de host contra imagenes `mkfs.ext4` |

## Cobertura ext4

Lectura:

- Superbloque en offset 1024, magic `0xEF53`, block size `1024 << log`, inode
  size potencia de dos entre 128 y block size, contadores de 64 bits.
- Descriptores de grupo de 32 y 64 bytes; `64bit`, `flex_bg`, `filetype`,
  `extents`, `metadata_csum`, `metadata_csum_seed`, `uninit_bg` (CRC16),
  `orphan_file`, journal presente pero sin replay, label y UUID.
- Inodos con tamano de 64 bits, uid/gid altos, `i_blocks`, flags y `i_block`.
- Extents con profundidad 0..5, huecos sparse y extents unwritten.
- Mapa legacy: 12 directos, simple, doble y triple indirecto.
- Directorios lineales y htree leídos como bloques (`.`, `..`, `rec_len` y
  `name_len` validados); en mutaciones, los htree de profundidad 0 se convierten
  a lineales y los de profundidad mayor se rechazan.
- Rutas absolutas/relativas a root (inodo 2), `.`, `..`, symlinks rapidos y
  lentos, maximo 40 enlaces.

Escritura fase 2:

- Creacion de ficheros regulares con datos en multiples extents o en multiples
  runs legacy (12 directos + un indirecto simple). Los runs fisicamente
  contiguos se fusionan; los no contiguos generan varios extents.
- Arbol de extents: raiz en `i_block` hasta 4 extents; con mas, hojas de
  profundidad 0 y una raiz de profundidad 1 con hasta 4 hojas (340 extents por
  hoja en 4 KiB, 84 en 1 KiB). Profundidades mayores se rechazan.
- `mkdir`: inodo con `links_count = 2`, bloque con `.`/`..`, checksum, enlace
  del padre +1 y `bg_used_dirs_count` +1.
- `symlink`: destino rapido dentro de `i_block` (<=60 bytes) o lento en bloques
  (hasta 4096 bytes).
- `hardlink`: incrementa `i_links_count` (maximo 65000), rechaza directorios y
  revierte si la entrada no cabe.
- `unlink`/`rmdir`: borrado de la entrada fusionando `rec_len` con la anterior
  (o dejando un hueco reutilizable), comprobacion de directorio vacio, descuento
  de enlaces, liberacion de bloques/hojas/inodo y `used_dirs` en `rmdir`.
- `rename`: mismo directorio o entre directorios; reemplazo in-place del
  destino; actualiza `..` del directorio movido y los enlaces de ambos padres;
  rechaza mover un directorio dentro de su propio subarbol, root, y mezclas
  fichero/directorio (`NotEmpty`, `IsADirectory`, `NotADirectory`,
  `InvalidRename`).
- `truncate`/`set_len`: reduccion liberando runs y colas de extents; crecimiento
  reservando runs nuevos, poniendo a cero los bloques nuevos y la cola del
  ultimo bloque parcial; reconstruye el arbol (hojas nuevas antes de escribir el
  inodo y liberacion de las antiguas despues).
- Crecimiento de directorios lineales: si ningun bloque tiene hueco se reserva
  un bloque, se inicializa con una entrada libre + cola de checksum y se anade
  al mapa del directorio.
- Contabilidad: `bg_free_blocks_count`, `bg_free_inodes_count`,
  `bg_used_dirs_count`, `bg_itable_unused`, `s_free_blocks_count` (lo/hi) y
  `s_free_inodes_count` con aritmetica comprobada.
- Checksums: superbloque CRC32c, descriptores CRC32c o CRC16 (`uninit_bg`),
  bitmaps CRC32c, inodos CRC32c y bloques de directorio CRC32c. En imagenes sin
  `metadata_csum` no se escriben checksums.
- `barrier()` se invoca explicitamente con `flush()` (y al final de las
  operaciones de escritura).
- Los inodos liberados usan `i_dtime = u32::MAX` para que `e2fsck` no los
  confunda con punteros bajos de la lista de huerfanos.

Rechazado con error tipado:

- `inline_data`, `encrypt`, `casefold`, `bigalloc`, `meta_bg`, `dirdata`,
  `compression`, `journal_dev`.
- Imagenes sucias o con `RECOVER` pendiente (no hay replay de journal).
- Inodos eliminados, tipos desconocidos, inodos inline o cifrados.
- Htree de profundidad mayor que 0 en mutaciones: no se mantiene el indice y se
  devuelve `WriteError::Filesystem(Error::UnsupportedFeature)`; los de
  profundidad 0 se convierten de forma segura a lineales. Tampoco se convierte
  un directorio lineal a htree ni se admiten xattrs `EA_INODE`.
- Extents unwritten y ficheros legacy
  con doble/triple indirecto en las operaciones que deben reescribir su mapa
  (`UnsupportedFeature`).
- Arboles de extents por encima de `MAX_DEPTH` o mas de
  `12 + block_size/4` bloques legacy (`FileTooLarge`).
- Falta de espacio (`NoSpace`) y nombres ya existentes (`AlreadyExists`), con
  rollback de las reservas y de la entrada de directorio.

## Integracion en el kernel (F3)

- `kernel-fs/src/block.rs` define `BlockDevice` (`Send + Sync`, 512 bytes por
  bloque) y `kernel-fs/src/ext4_fs.rs` lo adapta a este crate mediante
  `Ext4Device` (lectura y `WritableBlockDevice` cuando el bloque lo soporta).
- `kernel/src/virtio_blk.rs` implementa `VirtioBlockDevice`, que trocea las
  peticiones en bloques de 4 KiB con búfer bulk opcional de hasta 1 MiB y
  valida rango/overflow.
- `kernel-fs/src/ext4_fs/inode.rs` mantiene el `MountContext` por montaje y
  `lookup` consulta/llena `dir_cache.rs` usando `readdir_inode(ino)`;
  `ext4_fs/inode_cache.rs` comparte `InodeSlot` con referencias `Weak` y
  `ext4_fs/meta.rs` contiene helpers puros (merge de modo, tiempos, `dev_t` y
  errores xattr) para persistir metadatos.
- El VFS monta ext4 por fuente (`/dev/vda1` o `vda1`); el montaje de arranque
  es `RDONLY` y el RW se pide explicitamente. La escritura fase 2 esta cableada
  al VFS para datos, namespace, `truncate`, `mknod` (con `dev_t` persistido),
  xattrs persistentes (incluidos `security.capability` y ACLs) y metadatos
  mediante `set_inode_*`/`set_xattr`: `mode`/`owner`/tiempos sobreviven a
  remontajes y los setters devuelven `EROFS` en montajes de solo lectura. Los
  nanosegundos no se persisten (segundos).
- Los smokes `kernel-tests/qemu/ext4-smoke.py` y `ext4-rw-smoke.py` usan
  imagenes reales creadas con `mkfs.ext4`; el primero verifica `ls /mnt` y
  `cat /mnt/hello.txt` y el segundo ejercita create/write/mkdir/rename/append/
  truncate/hard link/symlink/unlink/rmdir con verificacion `e2fsck -fn`.

## Limitaciones de la fase 2

- Sin journal: no se anaden transacciones ni se hace replay. La consistencia
  ante caidas no esta garantizada. El orden de escritura intenta no perder
  datos ante errores de I/O (por ejemplo, el destino de `rename` se publica
  antes de borrar el origen), pero no hay atomicidad ante caidas.
- MMP (`INCOMPAT_MMP`) se rechaza en escritura: no se implementa el protocolo
  de multi-mount protection.
- Htree: los directorios `INDEX_FL` de profundidad 0 se convierten a lineales
  de forma segura al mutar; los de profundidad > 0 se rechazan con
  `UnsupportedFeature`. Tampoco se convierten directorios lineales a htree.
- Sin cuotas, project quotas ni verity; la contabilidad de quotas no se
  actualiza. Los xattrs (`user.*`, `trusted.*`, `security.*`, ACLs
  `system.posix_acl_*`) y los nodos especiales (`mknod` con `dev_t` en
  `i_block[0]`) sí se persisten; los xattrs `EA_INODE` se rechazan. Los
  timestamps se guardan en segundos (sin nanosegundos).
- Sin escritura en huecos sparse ni conversion de extents unwritten: el nuevo
  contenido se asigna en bloques nuevos. `truncate` conserva los huecos
  existentes y los trata como ceros.
- Sin crecer ficheros legacy mas alla de 12 directos + un indirecto simple.
- Sin liberar bloques de directorios que se quedan vacios (los directorios no
  encogen); solo se reutilizan sus huecos.
- Sin page cache ni cache de extents: cada operacion consulta el
  `BlockDevice`, salvo el ultimo bloque de tabla de inodos reutilizado por
  `inode`/`read_inode_raw`. Las APIs `*_at` y la omision de escrituras de
  inodo sin cambios reducen el trabajo por operacion; el adaptador de
  `kernel-fs` anade la cache de bloques con escritura diferida por barrera.
- Sin hilos: `Ext4` necesita `&mut self`; el kernel lo protege con un
  `SpinLock`.
- Los tiempos (`atime`/`ctime`/`mtime`) los aporta el llamante; la libreria no
  tiene reloj.
- `metadata_csum` se calcula al escribir, pero el lector no verifica checksums
  al montar ni repara checksums incorrectos.
- `allocate_inode`/`free_block`/`free_blocks` son primitivas de bajo nivel: el
  llamante debe pasar solo inodos/bloques reservados o liberados por estas APIs.
- Un unico filesystem y un unico dispositivo; sin overlay ni subvolumenes.

## Tests

```sh
cargo fmt -p ext4-ro -- --check
cargo test -p ext4-ro --offline
cargo clippy -p ext4-ro --all-targets --offline -- -D warnings
cargo check -p kernel-fs --all-targets --offline
```

Al ser miembro del workspace raiz, `cargo test --workspace --offline` tambien
ejecuta sus tests. La suite suma 112 tests en total (77 unitarios de `src/` y
35 de integracion en `tests/`, incluido `tests/at_api.rs` para las variantes
`*_at`); `readdir_inode` se usa desde el adaptador de `kernel-fs` para cachear
listados de directorio.

Los tests unitarios usan bytes sinteticos y no necesitan herramientas
externas; incluyen round-trips de checksums, codificacion de superbloque/GDT/
inodos, busqueda de runs y asignacion en un filesystem sintetico de dos grupos.

Los tests de integracion crean imagenes temporales con `mkfs.ext4` y, si
`e2fsck` esta disponible, comprueban que quedan limpias con `e2fsck -fn`:

- Imagen normal de 16 MiB (4 KiB, inode 256, features por defecto de
  e2fsprogs 1.47, `metadata_csum`).
- Imagen legacy de 16 MiB (1 KiB, `^64bit,^extent`) para indirectos,
  descriptores de 32 bytes y mutaciones sobre mapas directos/indirectos.
- Imagenes pequenas adicionales: `uninit_bg` sin `metadata_csum`, sin
  `metadata_csum`/`uninit_bg`, y una imagen de 8 MiB sin journal para probar
  `WriteError::NoSpace` y el rollback.
- Imagen de 8 MiB con bloques de 1 KiB para crecimiento de directorios,
  compactacion de entradas y `e2fsck -fn`.
- Imagen fragmentada a proposito (huecos de un bloque) para forzar varios
  extents, hojas de arbol de profundidad 1, `i_blocks` con metadata y
  `truncate` que reconstruye el arbol.
- Imagen llena bloque a bloque para verificar rollback de `mkdir`, `create`,
  `symlink` y `truncate` sin dejar entradas ni contadores inconsistentes.
- `mkdir`/`rmdir` con `.`/`..`, enlaces de padre y `used_dirs`; symlinks
  rapidos/lentos; hardlinks; `unlink` con liberacion final; `rename` dentro y
  entre directorios, reemplazo, ciclos y mezclas de tipo; `truncate` a cero, a
  bloque parcial y crecimiento con ceros.
- Reapertura en modo solo-lectura tras cada grupo de operaciones y verificacion
  del contenido y de los contadores libres.
- Imagen densa convertida a htree con `e2fsck -D` para verificar que las
  mutaciones convierten la raiz indexada de profundidad 0 a lineal sin
  corromper el directorio; los htree de profundidad > 0 se rechazan con
  `UnsupportedFeature`.

Si `mkfs.ext4` no esta disponible, los tests de imagen se saltan con un mensaje
y los unitarios siguen ejecutandose. Si `e2fsck` no esta disponible, la
verificacion de limpieza se omite.

## Seguridad

- Todo acceso a disco pasa por slices seguros; no hay `unsafe`.
- Los numeros de bloque, inodo, extent, `rec_len` y `name_len` se validan
  antes de usarse; los desbordamientos devuelven `Error::Corrupted`,
  `Error::OutOfBounds` o, en escritura, `WriteError::NoSpace`.
- Los contadores se actualizan con `checked_add`/`checked_sub` y los
  descriptores de 32 bytes rechazan valores que no caben.
- Las asignaciones grandes usan `try_reserve` y devuelven `Error::NoMemory`.
- Los appends pequeños (`<=64` bloques) a ficheros de mas de 1 MiB reservan
  runs contiguos de 256 bloques por inodo; el adaptador del kernel libera las
  reservas restantes al desmontar y la API expone `release_all_append_reservations`.
- Los ficheros llevan generacion unica de inodo ademas del numero para que el
  cache del kernel no reutilice paginas de un inodo borrado.
- No se confia en el contenido de la imagen: features desconocidas, estado
  sucio y journal pendiente se rechazan en el montaje.
- Las operaciones que reescriben un mapa construyen primero el arbol/indirecto
  nuevo, escriben el inodo y solo despues liberan la metadata antigua; los
  fallos intermedios liberan las reservas nuevas.
- Primitivas de bajo nivel (`allocate_inode`, `free_block`, `free_blocks`)
  confian en el llamante; no protegen bloques de metadata que esten marcados
  como asignados.
- Pendiente: fuzzing de parseo/escritura, verificacion de checksums al montar,
  journal/replay y pruebas de caida.

## Licencia

GPL-3.0-or-later. Cada archivo lleva la cabecera SPDX correspondiente.
