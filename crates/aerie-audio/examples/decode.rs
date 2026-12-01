//! Decodes an Ogg Vorbis file and prints its length and peak level.
//! Usage: cargo run -p aerie-audio --example decode -- file.ogg

fn main() {
    let path = std::env::args().nth(1).expect("usage: decode <file.ogg>");
    let bytes = std::fs::read(&path).expect("read");
    let clip = aerie_audio::decode::ogg(&bytes).expect("decode");
    let peak = clip.samples.iter().fold(0f32, |m, s| m.max(s.abs()));
    println!(
        "{path}: {} Hz, {:.3} s, peak {peak:.3}",
        clip.rate,
        clip.seconds()
    );
}
