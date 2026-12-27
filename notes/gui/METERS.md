# Window meters

On plantasjen, enable Ctrl+Shift+K and run `shepr-gui meters` in a
terminal after a couple of seconds. With multiple windows add
`--window PID`. Try scrolling the same pane in both modes, allowing
five seconds between changes for old peaks to expire. Copy performance
figures gives the same report. NVML and Wayland need that hardware check.

The GPUI fork keeps the window's vector atlas private. Only bench-support
exposes the scene, and it pulls Criterion and a crate that compiles C into
the build, so the meters name what was requested, not what was drawn. A
public Window capability query in the fork would tell them apart.
GPUI's profiler feature records a foreground journal even with no reader.
A runtime switch for frame-only timing would avoid that baseline cost.
The overlay reads this journal without turning on task tracing. New
submissions are Presented boundaries. Present events alone are replays.
Draw and Submit are CPU times. GPU completion would need renderer timestamps.

The server PID comes from the local socket peer, cached against the
socket inode and process start time. Layout evaluations spawn short-lived
children. Sampling them once per second would miss almost every run.

ABI references are the [NVML header](https://github.com/NVIDIA/go-nvml/blob/main/pkg/nvml/nvml.h)
and [DRM usage stats](https://docs.kernel.org/gpu/drm-usage-stats.html).

Private Xvfb and llvmpipe runs showed both modes at default sizes and
24/22/32 px, including a 400 by 260 window. An XDamage observer saw
no idle updates for four seconds with meters off, then one per second
after enabling. The first vector submission had a large one-off spike.
