//! A player's look (`PlayerSkin`): each field names a piece from the
//! character creator's lists (`Cosmetics/CharacterCreator/*.json`) as
//! `Id`, `Id.Colour` or `Id.Colour.Variant`. A piece is a model hung on
//! the player's model, with a texture of its own colour or a greyscale
//! one coloured by a gradient. Without a skin, the default pieces.

use std::collections::HashMap;

use aerie_protocol::proto;
use serde_json::Value;

use crate::blocks::Blocks;
use crate::entities::Part;

/// The skin's fields with the list each names a piece of, in drawing
/// order (the body first).
fn fields(s: &proto::PlayerSkin) -> [(&'static str, Option<&String>); 20] {
    [
        ("BodyCharacteristics", s.body_characteristic.as_ref()),
        ("Underwear", s.underwear.as_ref()),
        ("Faces", s.face.as_ref()),
        ("Eyes", s.eyes.as_ref()),
        ("Ears", s.ears.as_ref()),
        ("Mouths", s.mouth.as_ref()),
        ("FacialHair", s.facial_hair.as_ref()),
        ("Haircuts", s.haircut.as_ref()),
        ("Eyebrows", s.eyebrows.as_ref()),
        ("Pants", s.pants.as_ref()),
        ("Overpants", s.overpants.as_ref()),
        ("Undertops", s.undertop.as_ref()),
        ("Overtops", s.overtop.as_ref()),
        ("Shoes", s.shoes.as_ref()),
        ("HeadAccessory", s.head_accessory.as_ref()),
        ("FaceAccessory", s.face_accessory.as_ref()),
        ("EarAccessory", s.ear_accessory.as_ref()),
        ("SkinFeatures", s.skin_feature.as_ref()),
        ("Gloves", s.gloves.as_ref()),
        ("Capes", s.cape.as_ref()),
    ]
}

/// The lists that have a default piece worn without a skin.
const DEFAULTS: [&str; 7] = [
    "BodyCharacteristics",
    "Underwear",
    "Faces",
    "Eyes",
    "Ears",
    "Mouths",
    "Eyebrows",
];

#[derive(Default)]
pub struct Cosmetics {
    lists: HashMap<&'static str, Vec<Value>>,
    gradient_ids: HashMap<String, Vec<String>>,
}

/// What a player looks like: the body's gradient and the pieces.
#[derive(Clone, Debug, Default)]
pub struct Dressed {
    pub body: Option<(String, String)>,
    pub parts: Vec<Part>,
}

impl Cosmetics {
    fn list(&mut self, blocks: &Blocks, name: &'static str) -> &[Value] {
        self.lists.entry(name).or_insert_with(|| {
            blocks
                .read_root(&format!("Cosmetics/CharacterCreator/{name}.json"))
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
        })
    }

    /// The first gradient of a set (a colour when none is named).
    fn first_gradient(&mut self, blocks: &Blocks, set: &str) -> Option<String> {
        if self.gradient_ids.is_empty() {
            let sets = blocks
                .read_root("Cosmetics/CharacterCreator/GradientSets.json")
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
            for s in sets.iter().flat_map(|v| v.as_array()).flatten() {
                let (Some(id), Some(g)) = (s.get("Id").and_then(Value::as_str), s.get("Gradients"))
                else {
                    continue;
                };
                let ids = g
                    .as_object()
                    .map(|o| o.keys().cloned().collect())
                    .unwrap_or_default();
                self.gradient_ids.insert(id.to_owned(), ids);
            }
        }
        self.gradient_ids.get(set)?.first().cloned()
    }

    /// One piece from `list` as a skin field names it (`None`: the list's
    /// default piece).
    fn piece(
        &mut self,
        blocks: &Blocks,
        list: &'static str,
        spec: Option<&str>,
        body: Option<&(String, String)>,
    ) -> Option<(Part, Option<(String, String)>)> {
        let mut words = spec.unwrap_or_default().split('.');
        let id = words.next().filter(|s| !s.is_empty());
        let colour = words.next().map(str::to_owned);
        let variant = words.next().map(str::to_owned);
        let entry = {
            let l = self.list(blocks, list);
            match id {
                Some(id) => l
                    .iter()
                    .find(|e| e.get("Id").and_then(Value::as_str) == Some(id)),
                None => l
                    .iter()
                    .find(|e| e.get("IsDefaultAsset").and_then(Value::as_bool) == Some(true)),
            }
            .cloned()?
        };
        // A variant replaces what it names.
        let mut e = entry.clone();
        if let (Some(v), Some(vars)) = (&variant, entry.get("Variants"))
            && let Some(over) = vars.get(v).and_then(Value::as_object)
            && let Some(obj) = e.as_object_mut()
        {
            for (k, val) in over {
                obj.insert(k.clone(), val.clone());
            }
        }
        let s = |k: &str| e.get(k).and_then(Value::as_str).map(str::to_owned);
        let model = s("Model")?;
        if let Some(textures) = e.get("Textures").and_then(Value::as_object) {
            let t = colour
                .as_deref()
                .and_then(|c| textures.get(c))
                .or_else(|| textures.values().next())
                .and_then(|t| t.get("Texture"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            return Some((
                Part {
                    model,
                    texture: t,
                    gradient: None,
                },
                None,
            ));
        }
        let set = s("GradientSet");
        let gradient = match (&set, colour) {
            (Some(set), Some(c)) => Some((set.clone(), c)),
            // No colour named: the body's own when it is of the same set
            // (the face, ears and mouth in the skin's tone).
            (Some(set), None) => match body {
                Some(b) if &b.0 == set => Some(b.clone()),
                _ => self.first_gradient(blocks, set).map(|c| (set.clone(), c)),
            },
            _ => None,
        };
        let part = Part {
            model,
            texture: s("GreyscaleTexture"),
            gradient: gradient.clone(),
        };
        Some((part, gradient))
    }

    /// A look made up for a player without a skin (the server relays
    /// none): the same for the same name, so every client shows a player
    /// alike. A natural skin tone and hair colour, a haircut, a shirt
    /// (sometimes a jacket over it), trousers and shoes, from the pieces
    /// anyone may wear.
    pub fn made_up(&mut self, blocks: &Blocks, name: &str) -> proto::PlayerSkin {
        // FNV-1a of the name, then xorshift.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in name.bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
        let mut next = move |n: usize| -> usize {
            h ^= h << 13;
            h ^= h >> 7;
            h ^= h << 17;
            if n == 0 { 0 } else { (h % n as u64) as usize }
        };
        // The human tones come first in the skin set (the rest are
        // fantasy colours); the natural hair colours likewise.
        const TONES: usize = 22;
        const HAIRS: usize = 12;
        const EYES: usize = 6;
        let pick_set = |me: &mut Self, set: &str, first: usize, r: usize| -> Option<String> {
            me.first_gradient(blocks, set)?;
            let ids = me.gradient_ids.get(set)?;
            let n = ids.len().min(first);
            ids.get(r % n.max(1)).cloned()
        };
        let skin_tone = pick_set(self, "Skin", TONES, next(1000));
        let hair = pick_set(self, "Hair", HAIRS, next(1000));
        let eye = pick_set(self, "Eyes_Gradient", EYES, next(1000));
        let jacket = next(10) < 4;
        // One wearable piece of a list, coloured: `Id.Colour`.
        let mut piece = |me: &mut Self, list: &'static str, colour: Option<&String>| {
            let r = next(100_000);
            let r2 = next(100_000);
            let all: Vec<Value> = me
                .list(blocks, list)
                .iter()
                .filter(|e| e.get("Model").is_some() && e.get("Entitlements").is_none())
                .cloned()
                .collect();
            let e = all.get(r % all.len().max(1))?;
            let id = e.get("Id")?.as_str()?.to_owned();
            if let Some(t) = e.get("Textures").and_then(Value::as_object) {
                let keys: Vec<&String> = t.keys().collect();
                let k = keys.get(r2 % keys.len().max(1))?;
                return Some(format!("{id}.{k}"));
            }
            let set = e.get("GradientSet")?.as_str()?.to_owned();
            let c = match colour {
                Some(c) => c.clone(),
                None => pick_set(me, &set, usize::MAX, r2)?,
            };
            Some(format!("{id}.{c}"))
        };
        let haircut = piece(self, "Haircuts", hair.as_ref());
        let eyebrows = hair.as_ref().map(|h| format!("Medium.{h}"));
        let eyes = piece(self, "Eyes", eye.as_ref());
        let undertop = piece(self, "Undertops", None);
        let pants = piece(self, "Pants", None);
        let shoes = piece(self, "Shoes", None);
        let overtop = if jacket {
            piece(self, "Overtops", None)
        } else {
            None
        };
        proto::PlayerSkin {
            body_characteristic: skin_tone.map(|t| format!("Default.{t}")),
            underwear: Some("Suit".into()),
            face: Some("Face_Neutral".into()),
            eyes,
            ears: None,
            mouth: Some("Mouth_Default".into()),
            haircut,
            eyebrows,
            pants,
            undertop,
            overtop,
            shoes,
            ..Default::default()
        }
    }

    /// The pieces of a skin (or the defaults).
    pub fn dress(&mut self, blocks: &Blocks, skin: Option<&proto::PlayerSkin>) -> Dressed {
        let mut out = Dressed::default();
        let empty = proto::PlayerSkin::default();
        let named = fields(skin.unwrap_or(&empty));
        for (list, spec) in named {
            if spec.is_none() && (skin.is_some() || !DEFAULTS.contains(&list)) {
                continue;
            }
            if std::env::var("AERIE_SKIN_SKIP").is_ok_and(|v| v.split(',').any(|x| x == list)) {
                continue;
            }
            let Some((part, gradient)) =
                self.piece(blocks, list, spec.map(String::as_str), out.body.as_ref())
            else {
                if std::env::var_os("AERIE_SKIN_DEBUG").is_some() {
                    eprintln!("skin: {list} {spec:?} not dressed");
                }
                continue;
            };
            if std::env::var_os("AERIE_SKIN_DEBUG").is_some() {
                eprintln!("skin: {list} {spec:?} -> {:?}", part.model);
            }
            if list == "BodyCharacteristics" {
                // The body is the player's own model: only its colour.
                out.body = gradient;
                continue;
            }
            out.parts.push(part);
        }
        out
    }
}
