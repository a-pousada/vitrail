# Clean-Room Specification: Wallpaper Engine `PKGV` Archive Format

> **Clean-Room Notice:** Derived exclusively from structural binary observation of legitimate local Workshop `.pkg` archives (`PKGV0001`..`PKGV0024`). Contains no copyrighted code or assets.

## Observed Binary Layout (Little-Endian)

| Offset | Type | Field | Observed Semantics |
| :--- | :--- | :--- | :--- |
| `0x00` | `u32` | `magic_len` | Always `8` across `PKGV0001`..`PKGV0024`. |
| `0x04` | `[u8; magic_len]` | `magic` | ASCII version identifier `"PKGV0001"` through `"PKGV0024"`. |
| `0x04 + magic_len` | `u32` | `entry_count` | Number of packaged virtual files in the index table. |
| Repeated `entry_count` times | | | |
| `+0` | `u32` | `path_len` | Byte length of UTF-8 relative path. |
| `+4` | `[u8; path_len]` | `path` | Forward-slash UTF-8 virtual path (may contain spaces or non-ASCII UTF-8 such as Cyrillic/CJK). |
| `+4 + path_len` | `u32` | `offset` | Byte offset relative to `payload_base` (the first byte immediately after the entry table). |
| `+8 + path_len` | `u32` | `length` | Byte length of the file payload. |
| `payload_base` | `[u8; ..]` | `payload` | Concatenated raw file payloads addressed by `(payload_base + offset, length)`. |

## Invariants & Security Limits (Vitrail Implementation)
- Reject `magic_len > 32` or magic not starting with `"PKGV"`.
- Reject `entry_count > 65_536` and `path_len > 4096`.
- Normalize `\` to `/`, strip leading `./` or `/`, and reject any entry containing `..` or absolute roots.
- Enforce checked arithmetic `payload_base.checked_add(offset)?.checked_add(length)? <= archive.len()`.
- Support case-insensitive lookup fallback because Windows-authored scenes mix casing between `scene.json` references and `.pkg` table paths.

## Unknowns
- Semantic differences between minor `PKGV` revision numbers (`PKGV0001`..`PKGV0024`) appear to reflect editor schema revisions rather than container binary layout changes; no layout divergence was observed across 77 real Workshop `.pkg` files spanning `0001` to `0024`.
