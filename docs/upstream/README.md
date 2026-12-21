# Upstream issues

Tracked dependency bugs Metis cannot fix in-tree.

## wayland-rs — server/sys ObjectData UAF

- **Issue:** [Smithay/wayland-rs#949](https://github.com/Smithay/wayland-rs/issues/949)
- **Fix PR:** [Smithay/wayland-rs#1003](https://github.com/Smithay/wayland-rs/pull/1003)
  (v0.31.x backport offered there).
- **Closed:** [Smithay/wayland-rs#996](https://github.com/Smithay/wayland-rs/pull/996)
  was based on a wrong hypothesis and does **not** fix the crash (the new
  regression test still segfaults with it).
- **Corrected root cause (2026-12-20):** `resource_dispatcher` / `global_bind`
  write the handler's returned object data into the new object's user data
  after the handler already destroyed it (e.g. `info.done()` destructor event).
  Fix + v0.31.x backport verified (upstream test, valgrind, nested Metis +
  Chrome). Metis does **not** `[patch]` a fork — wait for crates.io / smithay
  bump.
- Evidence: [`wayland-rs-server-objectdata-uaf.md`](wayland-rs-server-objectdata-uaf.md)
- Blocks default-on `wp_color_management_v1` (`METIS_COLOR_MGMT=1` remains opt-in)
- **Wave 3b (2026-07-27 / recheck 2026-10-03 / PR 2026-11-14 / corrected
  2026-12-20):** do not flip Metis default-on until a wayland-backend release
  with the corrected fix is in the smithay lockfile. Metis pins
  wayland-backend via smithay; 0.3.16/0.3.17 changelogs only fix **client/sys**.
  After upstream merges + ships: flip `color_protocol_enabled()` to default-on
  with `METIS_COLOR_MGMT=0` opt-out, expand Chromium/Firefox/mpv QA, update
  USER_GUIDE.
