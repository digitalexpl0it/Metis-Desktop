# wayland-backend server: use-after-free when a request destroys the object it creates

Tracking: [Smithay/wayland-rs#949](https://github.com/Smithay/wayland-rs/issues/949).
The earlier proposed fix, [Smithay/wayland-rs#996](https://github.com/Smithay/wayland-rs/pull/996),
was based on a wrong hypothesis (destroy + same-id reuse in one batch) and does
**not** fix the crash; see [Correction](#correction-to-949--996).

Status (2026-12-20): root cause confirmed with a deterministic upstream test,
valgrind, and a real Metis + Chrome reproduction. Fix PR:
[Smithay/wayland-rs#1003](https://github.com/Smithay/wayland-rs/pull/1003)
(v0.31.x backport offered there; #996 closed; correction posted on #949).

## Root cause

`wayland-backend` `src/sys/server_impl/mod.rs`, `resource_dispatcher`:

1. A request with a `new_id` argument creates the child resource. `init_resource`
   allocates a `Box<ResourceUserData>` and the dispatcher keeps the raw pointer
   (`created = Some((child_id, child_udata_ptr))`).
2. The request handler runs. If it destroys the new object before returning, for
   example by sending a destructor event on it, `wl_resource_destroy` runs
   `resource_destructor`, which does `Box::from_raw(..)` and **frees** the user
   data. `PENDING_DESTRUCTORS` only defers the `ObjectData::destroyed` callback,
   not the free.
3. After the handler returns, the dispatcher still does
   `(*child_udata_ptr).data = child_data;`. That is a write into freed memory.
   The assignment also drops the old `Arc<UninitObjectData>` read out of the freed
   block. Its strong count was already released by the destructor, while a pending
   destructor entry still holds a clone, so that clone is now dangling. Under a
   real allocator this shows up as a segfault or as `malloc_consolidate(): unaligned
   fastbin chunk` some time later.

`global_bind` has the same pattern (`(*udata).data = obj_data` after
`GlobalHandler::bind`). The pure-Rust server (`rs`) mishandles the same case
differently: the object is already removed from the map, so
`client.map.with(..).unwrap()` panics in `common_poll.rs`.

In Metis the trigger is `wp_image_description_v1.get_information`: the handler
initialises the `wp_image_description_info_v1`, sends the info events and ends
with `info.done()`, which is a destructor event
(`metis-compositor/src/color_management/protocol.rs`, `send_image_description_info`).
Chromium/Ozone calls `get_information` on every output/surface image description
right after binding `wp_color_manager_v1`.

## Versions checked

| Item | Value |
|---|---|
| Smithay | `ac5991e` (master HEAD, what Metis pins) |
| wayland-backend (Metis lock) | 0.3.17 (crates.io latest), server/sys (`server_system`) |
| wayland-rs `v0.31.x` | `a76035e` (0.3.17 + edition-2024/MSRV commits only); bug at `mod.rs:1651` |
| wayland-rs `master` | `daec126`; bug at `mod.rs:1738` (and `global_bind` at `:1540`) |
| libwayland-server | 1.24.0 |
| rustc | 1.98.1 |

## Upstream regression test

`wayland-backend/src/test/created_object_destroyed.rs`, two tests expanded for all
four client/server backend combinations:

- `destroy_object_in_creating_request`: `test_global.get_secondary` handler calls
  `Handle::destroy_object` on the new secondary and returns its object data.
- `destroy_object_in_bind`: `GlobalHandler::bind` destroys the object it binds.

Both assert that the returned object data receives `ObjectData::destroyed` exactly
once and is not retained by the backend. `destroy_object` takes the same path as
a destructor event on sys (`wl_resource_destroy` under `PENDING_DESTRUCTORS`).

Unpatched results (identical on `master` and `v0.31.x`):

| Combination | Result |
|---|---|
| `*__server_sys` | SIGSEGV (exit 139) |
| `*__server_rs` | panic: ``called `Result::unwrap()` on an `Err` value: ()`` at `rs/server_impl/common_poll.rs:284` (`:324` for bind) |
| PR #996 branch, `*__server_sys` | still SIGSEGV (exit 139) |

valgrind, `destroy_object_in_creating_request__client_rs__server_sys` on master (trimmed):

```
Invalid write of size 8
   at resource_dispatcher::<()> (sys/server_impl/mod.rs:1738)
   by wl_event_loop_dispatch (libwayland-server.so.0.24.0)
   by InnerBackend<()>::dispatch_all_clients (mod.rs:441)
 Address 0x51633f8 is 8 bytes inside a block of size 32 free'd
   at free
   by drop_in_place::<Box<ResourceUserData<()>>>
   by resource_destructor::<()> (mod.rs:1800)
   by InnerHandle::destroy_object::<()> (mod.rs:611)
   by <ServerData as ObjectData<()>>::request (created_object_destroyed.rs:29)
   by resource_dispatcher::<()>::{closure} (mod.rs:1724)
 Block was alloc'd at
   at malloc
   by init_resource::<()> (mod.rs:1596)
   by resource_dispatcher::<()>::{closure} (mod.rs:1696)

Invalid read of size 8
   at <Arc<dyn ObjectData<()>> as Clone>::clone
   by InnerBackend<()>::dispatch_all_clients (mod.rs:448)   <- pending destructor, Arc already freed
ERROR SUMMARY: 19 errors from 11 contexts
```

## Metis reproduction

A nested winit compositor in an isolated `XDG_RUNTIME_DIR` (`METIS_COLOR_MGMT=1`,
`METIS_NO_SHELL=1`), driven by either a small client looping
`get_output` → `get_image_description` → `get_information`, or by Google Chrome
(`--ozone-platform=wayland`, `WAYLAND_DEBUG=client`).

| Run | Unpatched 0.3.17 | Patched (v0.31.x backport via local `[patch.crates-io]`) |
|---|---|---|
| Trigger client, 2000 iterations | SIGSEGV, 4/4 runs | 2000/2000 `info.done`, 3/3 runs, compositor alive |
| Trigger client, 100000 iterations | n/a | 100000/100000, compositor alive |
| Chrome | SIGSEGV ~1.5 s after start, right after 2× `get_information` | all `get_information` answered; 11 min clean run (Wikipedia + YouTube), compositor alive at the end |
| valgrind, 300 iterations | 11 invalid accesses (5702 errors) | 0 invalid accesses (only NVIDIA EGL zero-size alloc noise, also present unpatched) |
| Metis gate (fmt, clippy, 568 tests, deny) | — | all pass |

gdb, unpatched (trimmed):

```
Thread 1 "metis-composito" received signal SIGSEGV
#0 Atomic<usize>::fetch_sub (self=0x2ca1687751b32475)
#1 <Arc<dyn ObjectData<MetisState>> as Drop>::drop
#3 resource_dispatcher<MetisState> (opcode=1) at wayland-backend-0.3.17/src/sys/server_impl/mod.rs:1651
#5 wl_event_loop_dispatch
#10 Display<MetisState>::dispatch_clients
#11 MetisState::init_wayland_listener::{closure} (state.rs:1640)
```

valgrind "free'd at" stack in Metis (trimmed):

```
by resource_destructor::<MetisState> (mod.rs:1708)
by State<MetisState>::send_event (mod.rs:1207)
by WpImageDescriptionInfoV1::done
by metis_compositor::color_management::protocol::send_image_description_info (protocol.rs:465)
by <ImageDescriptionData as Dispatch2<WpImageDescriptionV1, _>>::request
by resource_dispatcher::<MetisState> (mod.rs:1634)
```

## Fix

In `resource_dispatcher` and `global_bind` (sys), check the new object's `alive`
flag (the same `Arc<AtomicBool>` that `resource_destructor` clears before freeing)
before storing the returned object data. If the object is already dead, call
`ObjectData::destroyed` on the returned data instead, so it gets the notification
it would have received had it been stored. The rs backend gets the matching
behaviour (no panic, `destroyed` called; the map entry's serial is checked).

Branches:

- `fix/server-sys-created-object-destroyed-in-request` (from `master` `daec126`), commit
  `452e32fe` — opened as [#1003](https://github.com/Smithay/wayland-rs/pull/1003)
- `backport/v0.31.x-created-object-destroyed` (from `v0.31.x` `a76035e`), commit `9e26f87b`
  plus a cherry-pick of upstream `121a8fbc` so the lib tests build on current rustc
  (local only; offered in #1003)

Upstream checks on the fix branches: `cargo test -p wayland-backend --all-features`
(110 / 105 tests), `wayland-tests` in six feature combinations, valgrind over the
`server_sys` and `server_rs` lib suites (0 errors), fmt and clippy clean on the
changed code. Pre-existing on `v0.31.x` and unrelated: repo-wide rustfmt style
drift, two `wayland-scanner` clippy lints, and
`protocol_errors::client_receive_generic_error` with `client_system` (fails the
same way without the fix).

## Correction to #949 / #996

The original report blamed "destroy `wp_image_description_v1` then reuse its id
for `wp_image_description_info_v1` in one batch". That was wrong. The id reuse is
incidental; the crash is the dispatcher writing the returned object data into an
object its own handler already destroyed. #996 (setting `PENDING_DESTRUCTORS`
during `dispatch_all_clients`) only defers the `destroyed()` callback, never the
free, and the destructor-event path already sets `PENDING_DESTRUCTORS` in
`send_event`, so #996 cannot affect this crash. The new regression tests segfault
on the #996 branch.

## Metis impact

Colour management stays opt-in (`METIS_COLOR_MGMT=1`) until a wayland-backend
release with the fix is on crates.io. Metis will not ship a `[patch]` to a fork.
