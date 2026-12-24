# Dependencies and consumer setup

The existing crate names and versions are retained. These are source forks,
not new crates.io releases. Use Git dependencies pinned to a full commit and
commit your application's Cargo.lock.

| Dependency | Public source | Revision |
| --- | --- | --- |
| wgpu family | https://github.com/enz1m/enzim-wgpu | `d75a19b3e11b8ef7395c7796700547c7e7c68887` |
| cosmic-text | https://github.com/enz1m/enzim-cosmic-text | `bf7bea0557b43a380a5bbb565cdcee5913afb850` |
| cryoglyph | https://github.com/enz1m/enzim-cryoglyph | `713c4d27dd2115ba8a210f5ba07a3fb241cccc61` |
| winit | https://github.com/enz1m/enzim-winit | `d8b896e1533a04b4a08a0491b577402cded11933` |
| AccessKit family | https://github.com/enz1m/enzim-accesskit | `de805f5e07c5bc1af633ecd2201958f8c7dc064e` |
| zbus family | https://github.com/enz1m/enzim-zbus | `e182645b56d15e637bb6c8144f99ebfa7f900716` |

The source dependency on softbuffer 0.4.8 is internal to this checkout, so its
Wayland alpha fix reaches applications without a sibling checkout.

## GitHub consumer

Use a full Git revision to keep application builds reproducible.

```toml
[dependencies]
iced = { git = "https://github.com/enz1m/enzim-iced.git", rev = "6fb8ed64462d5a855c16eb6c17e1dd0e8f678d38", features = ["a11y", "tokio"] }
```

## Workspace overrides

Cargo reads `[patch]` only from the root being built. Copy this table into your
application's root Cargo.toml (merge it with an existing table). The winit override
is necessary with `a11y`: AccessKit otherwise selects registry winit and its
`Window` type differs from the fork's. The zbus family overrides keep the
transport fix and generated types coherent across AccessKit and portal users.
This is required consumer setup, not something an iced dependency can propagate.

```toml
[patch.crates-io]
winit = { git = "https://github.com/enz1m/enzim-winit.git", rev = "d8b896e1533a04b4a08a0491b577402cded11933" }
zbus = { git = "https://github.com/enz1m/enzim-zbus.git", rev = "e182645b56d15e637bb6c8144f99ebfa7f900716" }
zbus_macros = { git = "https://github.com/enz1m/enzim-zbus.git", rev = "e182645b56d15e637bb6c8144f99ebfa7f900716" }
zbus_names = { git = "https://github.com/enz1m/enzim-zbus.git", rev = "e182645b56d15e637bb6c8144f99ebfa7f900716" }
zvariant = { git = "https://github.com/enz1m/enzim-zbus.git", rev = "e182645b56d15e637bb6c8144f99ebfa7f900716" }
zvariant_derive = { git = "https://github.com/enz1m/enzim-zbus.git", rev = "e182645b56d15e637bb6c8144f99ebfa7f900716" }
zvariant_utils = { git = "https://github.com/enz1m/enzim-zbus.git", rev = "e182645b56d15e637bb6c8144f99ebfa7f900716" }
```

When depending directly on wgpu, cosmic-text or AccessKit types, use the same
Git URL and full revision as this workspace. A registry source or another Git
URL creates a distinct Rust crate even when the version numbers match.

Accessibility uses AccessKit's Tokio worker. The default `async-io` runtime
must not be enabled for `accesskit_unix` alongside `tokio`.
