//! Prints an NPC role's behaviour tree as the server gets it, and any
//! problems found while expanding it.
//!
//! cargo run -p aerie-assets --example npc_brain -- <role> [Assets.zip]

use aerie_assets::{ctx::Ctx, pack::Pack, registries::npc_brain};

fn main() {
    let mut args = std::env::args().skip(1);
    let role = args.next().expect("role name");
    let zip = args.next().map(Into::into).unwrap_or_else(|| Pack::default_path().expect("Assets.zip"));
    let ctx = Ctx::new(Pack::open(&zip).unwrap());
    let files = ctx.file_store(aerie_assets::registries::npc_roles::ROLES).unwrap();
    let (tree, errors) = npc_brain::expand_role(&files.own, &role).expect("no such role");
    println!("{}", serde_json::to_string_pretty(&tree).unwrap());
    for e in errors {
        eprintln!("problem: {e}");
    }
}
