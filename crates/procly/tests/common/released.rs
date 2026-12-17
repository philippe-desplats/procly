//! The Rules block as each release that changed it wrote it, markers included, read by the integration tests and by the
//! unit tests of `rules.rs`.

/// Each block with the name of the release that first wrote it, the last one being the block written today. The ones
/// that name Services name `worker`, `web`, `api`, and the Group `dev` covering `web` and `api`.
pub const RELEASED_RULES: [(&str, &str); 4] = [
    ("0.1", include_str!("rules/0.1.md")),
    ("0.2", include_str!("rules/0.2.md")),
    ("0.5.1", include_str!("rules/0.5.1.md")),
    ("0.6.0", include_str!("rules/0.6.0.md")),
];
