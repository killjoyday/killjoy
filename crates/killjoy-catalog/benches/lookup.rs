//! How long loading the catalogue and labelling an activity take.
//!
//! Run it with `rcargo bench -p killjoy-catalog`. Like the engine's benchmark it
//! is a plain timed harness that prints a table and asserts nothing about
//! speed, because the build machine is shared.

use std::hint::black_box;
use std::time::Instant;

use killjoy_catalog::Catalog;

const JSON: &str = include_str!("../data/catalog.json");

fn time<T>(label: &str, rounds: u32, mut f: impl FnMut() -> T) {
    for _ in 0..rounds.min(100) {
        black_box(f());
    }
    let start = Instant::now();
    for _ in 0..rounds {
        black_box(f());
    }
    let each = start.elapsed() / rounds;
    println!("{label:<48} {each:>12.2?}");
}

fn main() {
    println!("catalog.json: {} bytes", JSON.len());
    time("parse and index the whole catalogue", 200, || {
        Catalog::from_json(JSON).unwrap()
    });
    let catalog = Catalog::builtin();
    let cases: &[(&str, Option<&str>, Option<&str>)] = &[
        ("Android app, known", Some("com.spotify.music"), None),
        ("Linux app, unknown", Some("org.example.Unknown"), None),
        (
            "Windows packaged app (family fallback)",
            Some("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            None,
        ),
        (
            "domain, deep subdomain",
            Some("firefox"),
            Some("a.b.c.music.amazon.com"),
        ),
        ("domain, unknown", Some("firefox"), Some("www.example.org")),
    ];
    for (label, app, domain) in cases {
        time(&format!("labels: {label}"), 1_000_000, || {
            catalog.labels(black_box(*app), black_box(*domain))
        });
    }
    time("domains_of_category(\"social\")", 10_000, || {
        catalog.domains_of_category(black_box("social"))
    });
}
