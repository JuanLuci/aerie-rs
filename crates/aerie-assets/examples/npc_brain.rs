//! Prints an NPC role's behaviour tree as the server gets it, and any
//! problems found while expanding it.
//!
//! cargo run -p aerie-assets --example npc_brain -- <role> [Assets.zip] [extra-role.json ...]
//!
//! Extra role files are added under their file name, for test roles.

use aerie_assets::{ctx::Ctx, pack::Pack, registries::npc_brain};

fn main() {
    let mut args = std::env::args().skip(1);
    let role = args.next().expect("role name");
    let zip = args
        .next()
        .map(Into::into)
        .unwrap_or_else(|| Pack::default_path().expect("Assets.zip"));
    let ctx = Ctx::new(Pack::open(&zip).unwrap());
    let mut files = ctx
        .file_store(aerie_assets::registries::npc_roles::ROLES)
        .unwrap()
        .own
        .clone();
    for extra in args {
        let path = std::path::Path::new(&extra);
        let key = path.file_stem().unwrap().to_string_lossy().into_owned();
        files.insert(
            key,
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap(),
        );
    }
    let (tree, errors) = npc_brain::expand_role(&files, &role).expect("no such role");
    println!("{}", serde_json::to_string_pretty(&tree).unwrap());
    for e in errors {
        eprintln!("problem: {e}");
    }
}
