# kernel-libs — documentación técnica

**Versión:** 0.3 · **Estado:** implementado en host, 62 tests

Documentación relacionada: [`interfaces.md`](interfaces.md) (API), [`estado-y-roadmap.md`](estado-y-roadmap.md) (estado),
[`estructura.md`](estructura.md) (árbol y límites) y
[`README.md` de docs](README.md) (índice).

Esta página es el índice de la documentación técnica. El contrato de cada tema
vive en `tecnica/`:

| Página | Contenido | Secciones |
|---|---|---|
| [`01-cpio.md`](tecnica/01-cpio.md) | Formato `newc`, parseo, consulta, constructor y errores. | §4.1-§4.5 |
| [`02-elf.md`](tecnica/02-elf.md) | ELF64: formatos, parseo, validación, carga y errores. | §2.1-§2.5 |
| [`03-pe-kbi.md`](tecnica/03-pe-kbi.md) | PE/COFF cargado y contrato del Kavrion Boot Image. | §6.1-§6.5 |
| [`04-texto-terminal.md`](tecnica/04-texto-terminal.md) | Helpers UTF-8 y números; modelo de terminal con SGR. | §3, §5.1-§5.3 |
| [`05-errores-tests-estado.md`](tecnica/05-errores-tests-estado.md) | Alcance, dependencias, pruebas y próximos pasos. | §1, §7-§9 |

Subcrate KMA: [`../kma/README.md`](../kma/README.md) y
[`../kma/docs/README.md`](../kma/docs/README.md) (documentación propia; no se
duplica aquí).

Regla de lectura: empieza por la página del formato o módulo que vas a tocar;
consulta `estructura.md` para el encaje y `README.md` de docs para el mapa de
tareas. Las referencias §N conservan la numeración de la antigua página única.
