# enzUI softbuffer 0.4.8 patch

## Upstream archive

- Package / version: `softbuffer` `0.4.8`
- Archive: <https://static.crates.io/crates/softbuffer/softbuffer-0.4.8.crate>
- Archive SHA-256:
  `aac18da81ebbf05109ab275b157c22a653bb3c12cf884450179942f81bcbf6c3`
- Upstream commit `d871852faa1137d4615b99b9ad31c3ba80f345b5`
  (`rust-windowing/softbuffer`), from the archive's `.cargo_vcs_info.json`
- Licence: MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`, unmodified)

## Change

Wayland buffers use `Argb8888` so compositors can preserve transparent pixels.
The software renderer supplies premultiplied pixels in the required byte order,
matching the GPU renderer's premultiplied output.

## How it reaches applications

The iced workspace depends directly on `vendor/softbuffer`. Keeping the source
inside this checkout makes the alpha fix available to every consumer without
an external sibling checkout or a root Cargo patch. The crate's original
manifest, README, changelog and licenses are retained.
