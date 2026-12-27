# No C dependencies

On a GPUI refresh keep the renderer's Rust CSS 3 matcher, x11rb
`dl-libxcb`, the libloading XKB adapter and wayland-backend without
`log`. The latter removes both C shims. libwayland keeps its own log
handler and Rust backend diagnostics go to stderr. Neither is forwarded
to Rust log. X11, XKB, Wayland and graphics libraries are runtime needs.

On bygg a temporary headless probe compared face indices against
zed-font-kit 0.3.0 on all 17 families (47 faces, matching fc-list).
Normal, italic and oblique at 0.5 through 1000 by 0.5 gave 102000
matches and no differences. The fontdb inventories compared equal.
The GPUI fork tests the matcher, including variable weight ranges, in
`gpui_renderer_wgpu`.

Recheck `brokkr deps`, actual build script outputs and `ldd` on all four
programs. The workspace rule can guard named packages, not features or
direct FFI. wayland-backend still declares cc and wayland-sys declares
pkg-config. Neither runs the tool. libfuzzer-sys is inactive. rayon-core
and wasm-bindgen-shared use links as labels. The Apple platform still
resolves font-kit in Cargo.lock.

Private X11 window on bygg, before e3c56aee9757ebfd and after
7f5ce577a7db28f0. The styled terminal and emoji were pixel-identical.
Both settled Master pictures differed only in the time (132 pixels
each). Shifted letters and braces worked. No live Wayland trial.
The GUI now has the same ldd list as the CLI and daemon (libc, libm,
libgcc_s, loader and vDSO). The layout worker omits libm.
