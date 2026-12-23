# free-list-alloc

Allocator de lista libre acotado sobre una arena estatica, para stubs de
arranque y kernels `no_std`. Vive en `libs/` y es miembro del workspace raiz;
no depende del kernel, de `kernel-core` ni de hardware, y no usa crates
externos.

- `no_std` fuera de tests (`#![cfg_attr(not(test), no_std)]`).
- `#![deny(unsafe_op_in_unsafe_fn)]`; todo `unsafe` lleva `// SAFETY:`.
- Tests de host con `std`.
- Errores tipados; sin `unwrap`/`expect`/`todo!` fuera de tests.
- Sin `static mut`; el estado global y el lock viven en el stub que lo usa.

## Uso

```rust
use core::cell::UnsafeCell;
use free_list_alloc::FreeListAllocator;

const N: usize = 1 << 20;

#[repr(align(16))]
struct Arena(UnsafeCell<[u8; N]>);

static ARENA: Arena = Arena(UnsafeCell::new([0; N]));

let mut allocator = FreeListAllocator::empty();
// SAFETY: la arena es estatica, exclusiva y esta alineada a 16. Solo se crea
// esta referencia una vez, antes de inicializar el allocator.
let arena = unsafe { &mut *core::ptr::slice_from_raw_parts_mut(ARENA.0.get().cast::<u8>(), N) };
if unsafe { allocator.init(arena) }.is_err() {
    return;
}

if let Some(ptr) = allocator.alloc(4096, 16) {
    // SAFETY: `ptr` viene de `alloc` y no se vuelve a usar tras liberarlo.
    unsafe { allocator.dealloc(ptr.as_ptr()) };
}
```

`alloc` devuelve `None` si el allocator no esta inicializado, `size == 0`,
`align` no es potencia de dos, o no hay un bloque libre que quepa. `dealloc`
acepta nulo y punteros que no validan (incluido un doble free obvio): los
ignora en vez de corromper la lista.

## API publica

| Elemento | Descripcion |
|---|---|
| `FreeListAllocator::empty()` | Allocator sin arena, en `const fn`. |
| `FreeListAllocator::init(&mut self, arena: &'static mut [u8])` | Inicializa con una arena unica; `unsafe`. Devuelve `InitError`. |
| `FreeListAllocator::alloc(size, align)` | First-fit; devuelve `Option<NonNull<u8>>`. |
| `FreeListAllocator::dealloc(ptr)` | Libera y coalesce; `unsafe`. |
| `arena_len()` / `is_initialized()` | Diagnostico de la arena. |
| `free_bytes()` / `largest_free()` | Recorrido O(n) de todos los bins libres (tests y logs). |
| `InitError` | `AlreadyInitialized`, `Empty`, `Misaligned`, `TooSmall`, `Overflow`. |
| `ARENA_ALIGN`, `BLOCK_ALIGN`, `HEADER_SIZE`, `MIN_BLOCK_SIZE` | Constantes de geometria. |

## Diseno

Cada bloque tiene una cabecera de 4 palabras alineada a 16 bytes: tamano con
el estado empaquetado en los bits bajos, `prev_size`, `link` siguiente y
`prev_link` anterior. El tamano es el total del bloque (cabecera, padding y
payload) y siempre es multiplo de 16; `prev_size` permite coalescer hacia
atras en O(1) y los dos enlaces mantienen listas dobles por clase de tamano.
Los bloques se reparten en bins exactos de 16 bytes hasta 8 KiB y bins
logaritmicos para bloques mayores; `alloc` elige el primer bin con un bloque
que quepa (split del sobrante), `dealloc` enlaza/desenlaza en O(1) y coalesca
con los vecinos libres. El payload de un bloque libre no se modifica.

El puntero de usuario se calcula como `align_up(bloque + HEADER_SIZE, align)`,
asi que las alineaciones mayores que 16 se resuelven dentro del propio bloque
sin mover la cabecera. Justo antes del puntero de usuario se guarda un token
`cabecera ^ BACKREF_MAGIC`; cuando la alineacion es 16 el token coincide con la
palabra `link` de la cabecera y, para alineaciones mayores, queda en el padding.
`dealloc` recupera la cabecera desde el token y valida estado, tamano,
alineacion y vecinos antes de tocar la lista. Un enlace obsoleto de la lista
libre no se interpreta como cabecera.

Tamano total, padding y direcciones se calculan con `checked_add`/
`checked_sub`; un desbordamiento devuelve `None` o `InitError::Overflow`.

### Limites

- Una sola arena por allocator; `init` solo se puede llamar una vez.
- La arena debe ser `'static`, exclusiva y estar alineada a 16.
- El allocator no es thread-safe por si mismo: el wrapper debe serializar
  `alloc`/`dealloc` (el stub UEFI usa un `AtomicBool`). Ese lock no deshabilita
  interrupciones: ningun handler que pueda interrumpir a un tenedor del lock
  debe asignar memoria (en el stub actual UEFI es monohilo y los handlers del
  kernel no asignan).
- No implementa `realloc`; el `GlobalAlloc` del stub usa el `realloc` por
  defecto (alloc + copia + dealloc).
- El coste por asignacion es la cabecera (32 bytes en x86_64) mas el redondeo
  a 16 bytes y el padding de alineacion; `alloc`/`dealloc` son O(1) amortizado
  en el caso comun de bins exactos y no recorren la lista global.
- Un `dealloc` con un puntero inventado que pase todas las validaciones sigue
  siendo responsabilidad del llamante (`unsafe`); no hay registro de
  asignaciones.

## Tests

```bash
cargo test -p free-list-alloc
```

Cubren alloc/free/reuso, alineaciones 1/8/16/64/4096, coalescing tras liberar
bloques contiguos, fragmentacion, no solapamiento con patrones de escritura,
agotamiento y recuperacion, tamano 0, peticiones gigantes, arena vacia/
desalineada/demasiado pequena, doble init y doble free.
