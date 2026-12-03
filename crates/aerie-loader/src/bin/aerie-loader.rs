//! `aerie-loader inspect FILE`: what a Mach-O image is made of.
//! `aerie-loader imports FILE`: its imports, one `dylib symbol` a line.

use std::collections::BTreeMap;

use aerie_loader::fixups::{Fixup, Fixups};
use aerie_loader::macho::Image;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(cmd), Some(path)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: aerie-loader inspect|imports FILE");
        std::process::exit(2);
    };
    let data = std::fs::read(path).unwrap_or_else(|e| fail(&format!("{path}: {e}")));
    let img = Image::parse(&data).unwrap_or_else(|e| fail(&e.0));
    let fx = Fixups::read(&img).unwrap_or_else(|e| fail(&e.0));
    match cmd.as_str() {
        "inspect" => inspect(&img, &fx),
        "imports" => {
            for (lib, i) in fx.by_dylib(&img) {
                println!("{lib} {}{}", i.name, if i.weak { " (weak)" } else { "" });
            }
        }
        _ => fail("unknown command"),
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("aerie-loader: {msg}");
    std::process::exit(1);
}

fn inspect(img: &Image, fx: &Fixups) {
    println!(
        "type {} flags {:#x} base {:#x} span {:#x}",
        img.filetype,
        img.flags,
        img.base(),
        img.span()
    );
    if let Some(id) = &img.id {
        println!("id {id}");
    }
    if let Some(e) = img.entry {
        println!("entry __TEXT+{e:#x} stack {:#x}", img.stack_size);
    }
    for s in &img.segments {
        println!(
            "segment {:<16} vm {:#012x}+{:#x} file {:#x}+{:#x} prot {}",
            s.name, s.vmaddr, s.vmsize, s.fileoff, s.filesize, s.initprot
        );
    }
    for (k, d) in img.dylibs.iter().enumerate() {
        println!("dylib {} {:?} {}", k + 1, d.kind, d.path);
    }
    let (mut rebases, mut binds) = (0, 0);
    for f in &fx.fixups {
        match f {
            Fixup::Rebase { .. } => rebases += 1,
            Fixup::Bind { .. } => binds += 1,
        }
    }
    let mut per: BTreeMap<&str, usize> = BTreeMap::new();
    for (lib, _) in fx.by_dylib(img) {
        *per.entry(lib).or_default() += 1;
    }
    println!(
        "fixups: {} imports, {rebases} rebases, {binds} binds, formats {:?}",
        fx.imports.len(),
        fx.formats
    );
    for (lib, n) in per {
        println!("  {n:5} from {lib}");
    }
    if img.dyld_info {
        println!("note: has old-style dyld info (not handled)");
    }
}
