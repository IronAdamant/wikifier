# Wikifier benchmark (recorded)

Recorded 2026-11-03 with the 5.0.0 Rust binary. These are the numbers the README Benchmarks section quotes. They are a record, not a script's live output: the script that wrote them compared against a retired implementation and is gone.

## Machine

- CPU: Intel(R) Xeon(R) Processor (4 cores)
- RAM: 15.6 GiB
- Kernel: Linux 6.12.94+
- Rust binary: rustc 1.83.0 (90b35a623 2024-11-26)
- Runs per cell: 5. Times are milliseconds, median (min–max).
- Peak RSS is one extra cold and warm `update-maps`, from `/usr/bin/time -v`, in kilobytes.
- Rust binary size: 2197456 bytes.

## Trees

| Size | Tree |
|---|---|
| small | three Python modules under `src/pkg` |
| medium | this repo's `src/` and `tests/` |
| large | Django shallow clone, map roots `django/` and `tests/` |

## Milliseconds

| Command | small | medium | large |
|---|---:|---:|---:|
| startup | 2 (1–2) | 2 (1–2) | 2 (1–2) |
| cold update-maps | 8 (7–13) | 62 (59–73) | 3142 (3114–3305) |
| warm update-maps | 4 (3–5) | 4 (4–5) | 246 (243–253) |
| session-bootstrap | 2 (1–2) | 2 (1–2) | 21 (21–21) |
| check-changes | 3 (2–3) | 5 (5–6) | 74 (73–76) |
| health --summary | 2 (1–2) | 1 (1–2) | 8 (8–9) |
| verify-wikis | 2 (1–2) | 1 (1–2) | 8 (7–8) |
| cycles | 2 (1–2) | 2 (2–2) | 54 (53–55) |

## Peak RSS (kbytes) and resolved file edges

| | small | medium | large |
|---|---:|---:|---:|
| cold update-maps RSS | 3384 | 4424 | 40012 |
| warm update-maps RSS | 3424 | 3476 | 13120 |
| resolved file edges | 2 | 98 | 9074 |

Startup is `wikifier --version` and does not depend on the tree, so that row repeats.
A cold run deletes `.wikifier_staging` and the generated health and library files first.
The warm run is the next `update-maps` on that same tree.
