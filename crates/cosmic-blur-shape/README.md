# cosmic-blur-shape

Tells cosmic-comp the shape of a layer-surface panel (corner radius, then padding) so the
background blur of a frosted theme stays inside the panel instead of the whole surface.

This is a copy of a crate shared with other COSMIC apps, kept here so the repository builds
on its own. `src/lib.rs` is identical to the original; only the libcosmic line in
Cargo.toml differs (it follows this repository's libcosmic source).
