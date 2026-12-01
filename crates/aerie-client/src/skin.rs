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
            (Some(set), None) => self.first_gradient(blocks, set).map(|c| (set.clone(), c)),
            _ => None,
        };
        let part = Part {
            model,
            texture: s("GreyscaleTexture"),
            gradient: gradient.clone(),
        };
        Some((part, gradient))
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
            let Some((part, gradient)) = self.piece(blocks, list, spec.map(String::as_str)) else {
                continue;
            };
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
