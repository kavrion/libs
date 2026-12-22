# ext4-ro fase 2: escritura sin journal

Documento de diseno de las operaciones de namespace y datos anadidas en la
fase 2. Complementa `README.md`; la fuente de verdad son los modulos de
`src/` y los tests de `tests/phase2.rs`.

## Alcance

Objetivo: poder instalar paquetes sobre una imagen ext4 escribible sin journal,
manteniendo la imagen limpia segun `e2fsck -fn`.

Incluido:

- `mkdir`, `symlink` (rapido y lento), `hardlink`.
- `unlink`, `rmdir` con compactacion de `rec_len`, liberacion de bloques,
  inodos y contabilidad de enlaces/`used_dirs`.
- `rename` en el mismo directorio y entre directorios, con reemplazo de
  destino, actualizacion de `..` y deteccion de ciclos.
- `truncate`/`set_len` a cualquier tamano, con liberacion y zero-fill.
- Crecimiento de directorios lineales y ficheros multi-extent con arbol de
  extents de un nivel (raiz -> hojas).
- `write_file_at`: escritura in-place por inodo/rango (solo bloques tocados,
  asignacion de huecos/cola, `write_fs_blocks` por runs y reconstruccion del
  mapa solo cuando cambian bloques o tamano).
- API por inodo (`create_file_at`, `mkdir_at`, `symlink_at`, `hardlink_at`,
  `unlink_at`, `rmdir_at`, `rename_at`, `readlink_ino`) para mutar sin
  resolver rutas completas ni repetir la busqueda del padre.
- Reutilizacion del ultimo bloque de tabla de inodos en `inode`/
  `read_inode_raw` y omision de la escritura de inodo en `update_inode` si la
  mutacion no cambia ningun campo.

Excluido deliberadamente: journal/replay y consistencia transaccional ante
caidas, cuotas, `fallocate`, escritura en huecos sparse, xattrs en inodos
compartidos (`EA_INODE`) y htree de profundidad mayor que cero. Los metadatos
de inodo, xattrs/ACLs, nodos especiales (FIFO/char/block/socket) y la
conversion segura de htree de profundidad 0 si estan soportados.

## Representacion interna

`layout::FileLayout` descompone un inodo en:

- `runs`: lista ordenada de `ExtentRun { logical, physical, len }`.
- `metadata`: hojas de extent o bloque indirecto simple que mapean los runs.
- `extents`: si el inodo usa arbol de extents o mapa legacy.

`layout::BuiltMap` contiene el `i_block` codificado, el numero de bloques de
metadata y la lista de bloques de metadata nuevos. El flujo de reescritura es:

1. Leer `FileLayout` del inodo.
2. Calcular el layout nuevo (anadir/quitar runs).
3. `build_map`: serializar raiz, hojas o indirecto; reservar y escribir la
   metadata nueva.
4. `commit_new_layout`: actualizar `i_size`, `i_blocks`, `i_block`, flags y
   tiempos en el inodo.
5. Liberar la metadata antigua y los bloques de datos que ya no se referencian.

Si el paso 3 o 4 falla, se liberan las reservas nuevas y el inodo conserva el
layout anterior. Esto no es atomico ante caidas (no hay journal), pero evita
perder datos ante errores de I/O y mantiene los contadores consistentes.

## Orden de las operaciones

- Crear fichero: inodo -> datos -> arbol -> escribir inodo -> insertar entrada.
  Si la entrada falla se liberan datos e inodo.
- `mkdir`: bloque con `.`/`..` -> inodo -> enlace del padre -> `used_dirs` ->
  entrada en el padre. Cualquier fallo revierte los pasos anteriores.
- `unlink`: borrar entrada -> liberar datos/hojas -> liberar inodo (o descontar
  enlace). Un fallo de I/O deja como mucho bloques sin referenciar; no hay
  garantia ante caidas.
- `rename`: publicar el nombre destino (parche in-place si existe; insercion
  con posible crecimiento si no) -> borrar el nombre origen -> actualizar `..`
  del directorio movido -> ajustar enlaces de padres -> liberar el destino
  reemplazado. Si falla el borrado del origen se intenta restaurar el destino.
- `truncate` a la baja: construir el arbol nuevo -> escribir inodo -> liberar
  hojas antiguas y runs eliminados. Al alza: reservar y poner a cero los
  bloques nuevos -> reconstruir arbol -> escribir inodo -> liberar hojas
  antiguas.

## Extension de directorios

`insert_dir_entry` recorre los bloques lineales buscando un hueco o una
division de `rec_len`. Si no cabe:

1. Reserva un bloque y lo inicializa como entrada libre + cola de checksum.
2. Inserta la entrada, calcula CRC32c del bloque y lo escribe.
3. Anade un run de un bloque al mapa del directorio con `commit_new_layout`.
4. Si el paso 3 falla, libera el bloque nuevo.

Los directorios nunca encogen: `remove_entry` fusiona el hueco con la entrada
anterior (o deja un hueco reutilizable si era la primera del bloque).

## Arbol de extents

- Hasta 4 runs: raiz de profundidad 0 en `i_block`.
- Mas de 4 runs: hojas de profundidad 0 y raiz de profundidad 1. Capacidad
  maxima: 4 hojas, con `(block_size - 12) / 12` extents por hoja.
- Los runs fisicamente y logicamente contiguos se fusionan si caben en
  `ee_len` (maximo 32768 bloques).
- `i_blocks` cuenta datos + hojas + indirecto legacy en unidades de 512 bytes.
- Unwritten extents y profundidad > 1 se rechazan en operaciones mutadoras.

## Contabilidad y checksums

Cada reserva/liberacion actualiza el bitmap, el descriptor de grupo, el
superbloque y los checksums correspondientes (`metadata_csum`, `uninit_bg`).
`mkdir`/`rmdir` y los renombrados de directorios actualizan
`bg_used_dirs_count`. `free_inode` escribe `i_dtime = u32::MAX` para evitar el
aviso de `low dtime` de `e2fsck`.

## Pruebas

`tests/phase2.rs` cubre, sobre imagenes `mkfs.ext4` reales:

- Creacion/borrado de directorios, symlinks rapidos/lentos, hardlinks.
- `unlink`/`rmdir`, doble `unlink`, `rmdir` no vacio, tipos incorrectos.
- `rename` dentro/entre directorios, reemplazo de fichero y directorio vacio,
  ciclos, mezclas fichero/directorio y enlaces de padres.
- `truncate` a cero, a bloque parcial, crecimiento con ceros, fichero
  multi-extent con hojas y reconstruccion del arbol.
- Crecimiento de directorios y compactacion de entradas.
- Rollback por falta de espacio en `mkdir`, `create`, `symlink` y `truncate`.
- Reapertura solo-lectura y `e2fsck -fn` tras cada escenario, ademas de
  comprobaciones de contadores libres.

La suite completa de `ext4-ro` suma 112 tests (77 unitarios de `src/tests/` y
35 de integracion en `tests/`, incluido `tests/at_api.rs` para las operaciones
por inodo).

## Persistencia de metadatos, xattrs, nodos especiales y htree

- **Metadatos de inodo**: `set_inode_mode`, `set_inode_owner` y
  `set_inode_times` codifican `mode`/`uid`/`gid`/`atime`/`mtime`/`ctime` en la
  tabla de inodos con su checksum y ejecutan `flush()`. `set_inode_mode`
  conserva los bits de tipo on-disk y aplica `mode & 0o7777`; `uid`/`gid`
  usan los campos bajos y altos de 16 bits. `nlink`, `size` e `i_blocks` se
  mantienen en las operaciones existentes.
- **Xattrs persistentes**: `get_xattr`, `set_xattr` (flags `XATTR_CREATE` /
  `XATTR_REPLACE`), `list_xattrs` y `remove_xattr` guardan los atributos en el
  area ibody del inodo (`i_extra_isize`) o en un bloque externo
  (`i_file_acl`). Los bloques externos llevan `h_magic`, `h_refcount`,
  `h_checksum` (CRC32c sobre numero de bloque + bloque) y `e_hash` por entrada.
  Los prefijos `user.`, `trusted.`, `security.` y los ACL
  `system.posix_acl_access`/`system.posix_acl_default` se mapean a los indices
  ext4 (1, 4, 6, 2 y 3). Los bloques compartidos (`h_refcount > 1`) se copian
  en lugar de modificarse; al vaciarse un inodo se liberan los bloques
  externos. `security.capability` se persiste como cualquier otro xattr.
- **Nodos especiales**: `mknod_at`/`mknod` crean inodos FIFO, char, block,
  socket o regulares vacios; char/block guardan `new_encode_dev` en
  `i_block[0]` e `Inode::device_number()`/`encode_device()`/`decode_device()`
  lo interpretan. `unlink`/`rename` tratan estos inodos como sin datos (no
  liberan el numero de dispositivo como si fuera un bloque).
- **Htree**: `make_linear_directory` acepta directorios `INDEX_FL` de
  profundidad 0, reconstruye el bloque raiz con `.`/`..` y el tail de
  `metadata_csum`, limpia `INDEX_FL` y continua con el camino lineal. Los
  htree con `indirect_levels > 0` se rechazan con `UnsupportedFeature` sin
  tocar la imagen. Las mutaciones de directorios htree de profundidad 0
  (create/unlink/rmdir/rename) funcionan y pasan `e2fsck -fn`.
- **Flush y estados sucios**: todas las mutaciones terminan con `flush()`, que
  ejecuta `WritableBlockDevice::barrier()`; el adaptador del kernel lo conecta
  con `VIRTIO_BLK_T_FLUSH` (legacy y moderno). Las imagenes con
  `INCOMPAT_RECOVER`, `STATE_ERROR` o sin `STATE_VALID` se rechazan al montar
  con `NeedsRecovery`/`NotClean` (`EIO` en el kernel); no se reproduce el
  journal. La consistencia ante caidas se limita al orden de escritura de las
  operaciones (datos antes que inodo/entrada) y al barrier final por mutacion.

Tests nuevos en `tests/persistence.rs`: persistencia de metadatos tras
remontar, xattrs en ibody y bloque externo (incluida lectura de atributos
creados con `debugfs`), nodos de dispositivo con `e2fsck -fn`, y conversion de
directorios htree reales creados con `e2fsck -fyD`.

## Integracion actual en kernel-fs y pendientes

`kernel-fs/src/ext4_fs.rs` ya conecta esta API con el VFS: `Ext4Device`
implementa `WritableBlockDevice` sobre virtio-blk (con flush/barrier), el
adaptador monta la raiz, traduce `lookup`/`readdir`/`read`/`write`/`create`/
`mkdir`/`unlink`/`rmdir`/`symlink`/`hard_link`/`rename`/`truncate`/`mknod` y
los cuatro metodos de xattrs, y mantiene caches por montaje (bloques, inodos
con `Weak<InodeSlot>` y directorios `dir_cache.rs`). Los metadatos mutados se
persisten en disco mediante las nuevas primitivas de `ext4-ro`; `fsync`/`sync`
llaman a `Inode::sync()` y alcanzan el barrier del dispositivo.
`readdir_inode(ino)` permite listar un directorio ya resuelto sin repetir el
path walk y lo usa el adaptador para poblar la cache de directorios;
`for_each_entry_in(ino, visit)` recorre el directorio en streaming por bloques
con nombre prestado y es la base del snapshot cacheado de `readdir_cached`.

Pendientes de la libreria y de su integracion:

1. Verificacion de checksums al montar (hoy se calculan al escribir pero no se
   validan al leer) y journal/replay (hoy se rechazan imagenes que lo
   necesitan; `e2fsck -fn` queda como verificacion offline).
2. ~~Soporte htree.~~ Resuelto para profundidad 0 con conversion lineal segura;
   los arboles de profundidad mayor se rechazan.
3. ~~Persistencia en disco de `mode`/`owner`/tiempos.~~ Resuelto con
   `set_inode_mode`/`set_inode_owner`/`set_inode_times` y `set_xattr`; los
   nanosegundos de ext4 (`*_extra`) no se persisten.
4. ~~Primitiva de escritura por bloques que evite la reescritura completa de cada
   write offset.~~ Resuelto con `Ext4::write_file_at` y `write_fs_blocks`.
