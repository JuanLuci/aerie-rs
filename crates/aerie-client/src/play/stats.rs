//! The player's own stats (health, stamina, mana…) as the server keeps them
//! (spec 17): the types from `UpdateEntityStatTypes`, the values and the
//! modifiers on the bounds from the player entity's `EntityStatsUpdate`s.

use std::collections::HashMap;

use aerie_protocol::proto;

#[derive(Clone, Debug)]
struct Type {
    name: String,
    base: f32,
    min: f32,
    max: f32,
}

#[derive(Clone, Debug, Default)]
struct Value {
    value: f32,
    /// Modifiers by key: on the max (true) or the min, multiplicative, amount.
    modifiers: HashMap<String, (bool, bool, f32)>,
}

/// A stat as the HUD draws it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    pub value: f32,
    pub min: f32,
    pub max: f32,
}

impl Bar {
    /// How full, 0..1.
    pub fn fraction(&self) -> f32 {
        if self.max > self.min {
            ((self.value - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

#[derive(Default)]
pub struct Stats {
    types: HashMap<i32, Type>,
    values: HashMap<i32, Value>,
}

impl Stats {
    pub fn update_types(&mut self, m: &proto::UpdateEntityStatTypes) {
        if m.r#type == proto::UpdateType::INIT {
            self.types.clear();
        }
        for (i, t) in m.types.iter().flatten() {
            if m.r#type == proto::UpdateType::REMOVE {
                self.types.remove(i);
                continue;
            }
            self.types.insert(
                *i,
                Type {
                    name: t.id.clone().unwrap_or_default(),
                    base: t.value,
                    min: t.min,
                    max: t.max,
                },
            );
        }
    }

    /// The entity updates; only `own` (the player's network id) is read.
    pub fn update_entities(&mut self, m: &proto::EntityUpdates, own: i32) {
        for e in m.updates.iter().flatten().filter(|e| e.network_id == own) {
            for c in e.updates.iter().flatten() {
                if let proto::ComponentUpdate::EntityStatsUpdate(s) = c {
                    for (stat, ops) in &s.entity_stat_updates {
                        for op in ops {
                            self.apply(*stat, op);
                        }
                    }
                }
            }
        }
    }

    /// The bounds of `stat` with its modifiers: additive amounts summed onto
    /// the type's bound, then the multiplicative amounts summed multiply it.
    fn bounds(&self, stat: i32) -> (f32, f32) {
        let (min, max) = self.types.get(&stat).map_or((0.0, 0.0), |t| (t.min, t.max));
        let Some(v) = self.values.get(&stat) else {
            return (min, max);
        };
        let bound = |base: f32, on_max: bool| {
            let (mut add, mut mul, mut any) = (0.0, 0.0, false);
            for (m_max, m_mul, amount) in v.modifiers.values() {
                if *m_max != on_max {
                    continue;
                }
                if *m_mul {
                    mul += amount;
                    any = true;
                } else {
                    add += amount;
                }
            }
            (base + add) * if any { mul } else { 1.0 }
        };
        (bound(min, false), bound(max, true))
    }

    fn apply(&mut self, stat: i32, u: &proto::EntityStatUpdate) {
        use proto::EntityStatOp as Op;
        let base = self.types.get(&stat).map_or(0.0, |t| t.base);
        if u.op == Op::REMOVE {
            self.values.remove(&stat);
            return;
        }
        let modifier = |m: &proto::Modifier| {
            (
                m.target == proto::ModifierTarget::MAX,
                m.calculation_type == proto::CalculationType::MULTIPLICATIVE,
                m.amount,
            )
        };
        let v = self.values.entry(stat).or_insert_with(|| Value {
            value: base,
            ..Default::default()
        });
        match u.op {
            Op::INIT => {
                v.value = u.value;
                v.modifiers = u
                    .modifiers
                    .iter()
                    .flatten()
                    .map(|(k, m)| (k.clone(), modifier(m)))
                    .collect();
            }
            Op::SET => v.value = u.value,
            Op::ADD => v.value += u.value,
            Op::RESET => v.value = base,
            Op::PUT_MODIFIER => {
                if let (Some(k), Some(m)) = (&u.modifier_key, &u.modifier) {
                    v.modifiers.insert(k.clone(), modifier(m));
                }
            }
            Op::REMOVE_MODIFIER => {
                if let Some(k) = &u.modifier_key {
                    v.modifiers.remove(k);
                }
            }
            _ => {}
        }
        let (min, max) = self.bounds(stat);
        let v = self.values.get_mut(&stat).unwrap();
        match u.op {
            Op::MINIMIZE => v.value = min,
            Op::MAXIMIZE => v.value = max,
            _ => v.value = v.value.clamp(min, max.max(min)),
        }
    }

    /// The stat named `name` (`Health`, `Stamina`…), once the server sent it.
    pub fn get(&self, name: &str) -> Option<Bar> {
        let (id, _) = self.types.iter().find(|(_, t)| t.name == name)?;
        let v = self.values.get(id)?;
        let (min, max) = self.bounds(*id);
        Some(Bar {
            value: v.value,
            min,
            max,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types() -> proto::UpdateEntityStatTypes {
        let t = |id: &str, max: f32| proto::EntityStatType {
            id: Some(id.into()),
            value: max,
            min: 0.0,
            max,
            min_value_effects: None,
            max_value_effects: None,
            reset_behavior: Default::default(),
            hide_from_tooltip: false,
        };
        proto::UpdateEntityStatTypes {
            r#type: proto::UpdateType::INIT,
            max_id: 2,
            types: Some(vec![(0, t("Health", 100.0)), (1, t("Stamina", 10.0))]),
        }
    }

    fn op(op: proto::EntityStatOp, value: f32) -> proto::EntityStatUpdate {
        proto::EntityStatUpdate {
            op,
            predictable: false,
            value,
            modifiers: None,
            modifier_key: None,
            modifier: None,
        }
    }

    fn entity(own: i32, stat: i32, ops: Vec<proto::EntityStatUpdate>) -> proto::EntityUpdates {
        proto::EntityUpdates {
            removed: None,
            updates: Some(vec![proto::EntityUpdate {
                network_id: own,
                removed: None,
                updates: Some(vec![proto::ComponentUpdate::EntityStatsUpdate(Box::new(
                    proto::EntityStatsUpdate {
                        entity_stat_updates: vec![(stat, ops)],
                    },
                ))]),
            }]),
        }
    }

    #[test]
    fn values_follow_the_changes_of_the_own_entity_only() {
        let mut s = Stats::default();
        s.update_types(&types());
        assert_eq!(s.get("Health"), None);
        s.update_entities(&entity(7, 0, vec![op(proto::EntityStatOp::INIT, 100.0)]), 7);
        s.update_entities(&entity(7, 0, vec![op(proto::EntityStatOp::ADD, -25.0)]), 7);
        // Someone else's health does not move ours.
        s.update_entities(&entity(8, 0, vec![op(proto::EntityStatOp::SET, 1.0)]), 7);
        let h = s.get("Health").unwrap();
        assert_eq!((h.value, h.max), (75.0, 100.0));
        assert_eq!(h.fraction(), 0.75);
        s.update_entities(&entity(7, 0, vec![op(proto::EntityStatOp::ADD, -500.0)]), 7);
        assert_eq!(s.get("Health").unwrap().value, 0.0);
    }

    #[test]
    fn a_modifier_on_the_max_raises_it() {
        let mut s = Stats::default();
        s.update_types(&types());
        s.update_entities(&entity(1, 1, vec![op(proto::EntityStatOp::INIT, 10.0)]), 1);
        let mut put = op(proto::EntityStatOp::PUT_MODIFIER, 0.0);
        put.modifier_key = Some("Armor_ADDITIVE".into());
        put.modifier = Some(proto::Modifier {
            target: proto::ModifierTarget::MAX,
            calculation_type: proto::CalculationType::ADDITIVE,
            amount: 1.0,
        });
        s.update_entities(
            &entity(1, 1, vec![put, op(proto::EntityStatOp::MAXIMIZE, 0.0)]),
            1,
        );
        let st = s.get("Stamina").unwrap();
        assert_eq!((st.value, st.max), (11.0, 11.0));
    }
}
