# Validation

Check all workspace targets with all features enabled:

```sh
cargo +1.95.0 check --locked --workspace --all-targets --all-features
cargo +1.95.0 fmt --all -- --check
```

The focused tests below exercise editing, accessibility, text and material
rendering, atlas reuse, and scrolling. GPU tests require a compatible adapter.

```sh
cargo +1.95.0 test --locked --workspace --lib --all-features history_
cargo +1.95.0 test --locked --workspace --lib --all-features surrounding_tests
cargo +1.95.0 test --locked --workspace --lib --all-features accessibility_publication
cargo +1.95.0 test --locked --workspace --all-features --test rich_text_enzui a_keyed_highlight_background_follows_the_resolver
cargo +1.95.0 test --locked --workspace --all-features --test text_atlas_growth growth_
cargo +1.95.0 test --locked --workspace --all-features --test text_atlas_growth newly_revealed
cargo +1.95.0 test --locked --workspace --all-features --test text_atlas_growth a_capped_atlas
cargo +1.95.0 test --locked --workspace --all-features --test material_composite_pass glass_composites
cargo +1.95.0 test --locked --workspace --all-features --test rounded_clip_elision a_label_
cargo +1.95.0 test --locked --workspace --lib --all-features scroll_timing_tests
cargo +1.95.0 test --locked --workspace --lib --all-features distant_navigation_keeps_a_bounded_set_of_line_caches
```
