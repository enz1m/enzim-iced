# Fork provenance and scope

Upstream: https://github.com/iced-rs/iced

Upstream base: `10e9b995eb5af74dbac08ed62b01971fe7e495b2`.

## Fork features

- Presentation-aware layout, retained scenes and independent motion.
- Glass, rounded clipping, damage-based rendering, and bounded image and text caches.
- Rich text, editing, font selection, scrolling, overlays and cached components.
- Native window controls, accessibility, frame scheduling and guest surfaces.
- Matching drawing contracts in the hardware and software renderers.

The fork retains upstream crate names, history and the MIT license. Bundled
Fira Sans faces keep their OFL notice, and softbuffer keeps both licenses.

See [the dependency guide](docs/DEPENDENCIES.md) for source pins and
[validation](VALIDATION.md) for build and test commands.

## Graphics memory retention

GPU suballocation pools use 4 MiB blocks to limit unused capacity.
Unused alpha-target levels age out after ten seconds when rendering resumes.
Animation lanes release cached frame targets after ten idle seconds and
recreate them with a full repaint on their next start.

## Text startup and caching

The system font index is read from cosmic-text's on-disk cache, and the
process catalog starts building on a background thread when `iced_winit::run`
begins. Shaped runs are shared across text buffers and age out after
`SHAPE_RUN_FRAMES` rendered frames without reuse. Keyed `fill_text` entries
are laid out again without reshaping when only their bounds change.
