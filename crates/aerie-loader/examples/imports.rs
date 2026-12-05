//! Report which of a Mach-O dylib's imports the Darwin layer can answer,
//! grouped by the library each is attributed to. Maps nothing and runs no
//! init code — it only parses the image and calls the real resolver, so it
//! is safe to point at any bundled dylib.
//!
//!   cargo run -p aerie-loader --example imports -- path/to/lib.dylib

use aerie_loader::darwin::image;
use aerie_loader::fixups::Fixups;
use aerie_loader::macho::Image;

fn main() {
    let path = std::env::args().nth(1).expect("usage: imports <dylib>");
    let data = std::fs::read(&path).expect("read dylib");
    let data: &'static [u8] = Box::leak(data.into_boxed_slice());
    // Pick the arm64 slice out of a fat (universal) binary if needed.
    let data = aerie_loader::macho::arm64_slice(data).expect("arm64 slice");
    let img = Image::parse(data).expect("parse Mach-O");
    let fx = Fixups::read(&img).expect("read fixups");
    let by = fx.by_dylib(&img);

    let mut missing: Vec<(String, String)> = Vec::new();
    let mut answered = 0usize;
    for (lib, imp) in &by {
        if image::answer(lib, &imp.name).is_some() {
            answered += 1;
        } else {
            missing.push((lib.to_string(), imp.name.clone()));
        }
    }
    println!("{answered} of {} imports answered", by.len());
    if missing.is_empty() {
        println!("all imports resolved \u{2713}");
    } else {
        missing.sort();
        println!("unanswered ({}):", missing.len());
        for (lib, name) in &missing {
            println!("  {lib}\t{name}");
        }
    }
}
