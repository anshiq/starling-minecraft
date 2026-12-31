//! `/effect` (EffectCommands) and `/enchant` (EnchantCommand).
use super::{Arg, CommandError, Context, R, Target, err, texts};
use mod_api::EquipmentSlot;
use sunrise_game_data::text::{self, Style, Text};
use sunrise_gameplay_common::game::{
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    player_identity::PlayerIdentityGameExt1 as _,
};
use sunrise_items::equipment::MAINHAND;
use sunrise_level::{
    brewing::{self, namespaced},
    effects::EffectInstance,
};

/// `CommandResponseTracker` over targets (26.4): every selected target is
/// tracked with the count of effects applied to (or removed from) it; the
/// total is the command's result, and the success messages and the failure
/// dispatch (`ElementType.NON_ZERO` for feedback, `ANY` for the give/clear
/// errors) read the tracked and the non-zero counts from it.
#[derive(Default)]
pub(in crate::game) struct Tracker {
    pub(in crate::game) total: i32,
    pub(in crate::game) tracked: Vec<(Target, i32)>,
}
impl Tracker {
    pub(in crate::game) fn track(&mut self, t: Target, value: i32) {
        self.total += value;
        self.tracked.push((t, value));
    }
    pub(in crate::game) fn nonzero_count(&self) -> usize {
        self.tracked.iter().filter(|(_, v)| *v != 0).count()
    }
    /// The only target with a non-zero value, when exactly one has one.
    pub(in crate::game) fn only_nonzero(&self) -> Option<(Target, i32)> {
        let mut changed = self.tracked.iter().filter(|(_, v)| *v != 0);
        match (changed.next(), changed.next()) {
            (Some(&(t, v)), None) => Some((t, v)),
            _ => None,
        }
    }
}
impl crate::game::ServerGame<'_> {
    /// `ResourceOrTagArgument.getResourceOrTag`'s iterable (26.4): one
    /// effect, or a `minecraft:mob_effect` tag's effects (unknown entries
    /// drop out, as an unbound holder set's would). An empty tag gives an
    /// empty list, which the commands refuse with
    /// `commands.effect.no_effects`.
    pub(in crate::game::server_side) fn effect_args(
        &self,
        ctx: &Context,
    ) -> R<Vec<&'static brewing::EffectDef>> {
        let Some(Arg::Resource(id)) = ctx.get("effect") else {
            return Err(err("argument.resource.invalid_type", &[]));
        };
        if let Some(tag) = id.strip_prefix('#') {
            let mut out: Vec<&'static brewing::EffectDef> = Vec::new();
            for entry in self.tag_entries("mob_effect", tag) {
                if let Some(def) = brewing::effect(&entry)
                    && !out.iter().any(|have| have.id == def.id)
                {
                    out.push(def);
                }
            }
            Ok(out)
        } else {
            brewing::effect(id).map(|def| vec![def]).ok_or_else(|| {
                err(
                    "argument.resource.not_found",
                    &[id, &"minecraft:mob_effect"],
                )
            })
        }
    }
    /// The executing entity for argument-less forms (the player).
    pub(in crate::game::server_side) fn living_targets(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<Vec<Target>> {
        if ctx.get("targets").is_some() {
            self.entities(lp, ctx, "targets", false)
        } else {
            Ok(vec![self.implied_player(lp)])
        }
    }
    /// `EffectCommands.clearEffects` / `clearEffect` (26.4): the specific
    /// form removes every effect of the resource-or-tag from every target,
    /// counting each removal, like `giveEffect` counts each application.
    pub(in crate::game::server_side) fn cmd_effect_clear(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let effects = if ctx.get("effect").is_some() {
            Some(self.effect_args(ctx)?)
        } else {
            None
        };
        if let Some(effects) = &effects
            && effects.is_empty()
        {
            return Err(err("commands.effect.no_effects", &[]));
        }
        let mut tracker = Tracker::default();
        for t in self.living_targets(lp, ctx)? {
            let removed = match (&effects, t) {
                (None, Target::Player | Target::Guest(_)) => i32::from(
                    self.for_player(lp, t, |g, lp| g.remove_player_effects(lp, None))
                        .unwrap_or(false),
                ),
                (Some(effects), Target::Player | Target::Guest(_)) => effects
                    .iter()
                    .filter(|e| {
                        self.for_player(lp, t, |g, lp| g.remove_player_effects(lp, Some(e.index)))
                            .unwrap_or(false)
                    })
                    .count()
                    as i32,
                (None, Target::Mob(id)) => i32::from(
                    super::entity_key_of(&lp.common.lv.store, id)
                        .and_then(|key| {
                            self.with_mob_turn(lp, key, |t| {
                                t.mob.retain_effects(t.synced, |_| false)
                            })
                        })
                        .unwrap_or(false),
                ),
                (Some(effects), Target::Mob(id)) => {
                    let mut removed = 0;
                    for e in effects {
                        let name = namespaced(e.id);
                        if super::entity_key_of(&lp.common.lv.store, id)
                            .and_then(|key| {
                                self.with_mob_turn(lp, key, |t| {
                                    t.mob.retain_effects(t.synced, |x| x.id != name)
                                })
                            })
                            .unwrap_or(false)
                        {
                            removed += 1;
                        }
                    }
                    removed
                }
                _ => 0,
            };
            tracker.track(t, removed);
        }
        if tracker.total == 0 {
            return Err(match &effects {
                None => err("commands.effect.clear.everything.failed", &[]),
                Some(_) if tracker.tracked.len() == 1 => CommandError::new(Text::translate(
                    "commands.effect.clear.specific.failed.single",
                    &[self.target_name(lp, tracker.tracked[0].0)],
                )),
                Some(_) => CommandError::new(Text::translate(
                    "commands.effect.clear.specific.failed.multiple",
                    &[Text::literal(tracker.tracked.len().to_string())],
                )),
            });
        }
        let message = match (&effects, tracker.only_nonzero()) {
            (None, Some((one, _))) if tracker.nonzero_count() == 1 => Text::translate(
                "commands.effect.clear.everything.success.single",
                &[self.target_name(lp, one)],
            ),
            (None, _) => Text::translate(
                "commands.effect.clear.everything.success.multiple",
                &[Text::literal(tracker.nonzero_count().to_string())],
            ),
            (Some(_), Some((one, value))) if tracker.nonzero_count() == 1 => Text::translate(
                "commands.effect.clear.specific.success.single",
                &[Text::literal(value.to_string()), self.target_name(lp, one)],
            ),
            (Some(_), _) => Text::translate(
                "commands.effect.clear.specific.success.multiple",
                &texts(&[
                    Text::literal(tracker.total.to_string()),
                    Text::literal(tracker.nonzero_count().to_string()),
                ]),
            ),
        };
        self.feedback(lp, message);
        Ok(tracker.total)
    }
    /// `EnchantCommand.enchant`: enchant each living target's main-hand stack.
    pub(in crate::game::server_side) fn cmd_enchant(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let Some(Arg::Resource(id)) = ctx.get("enchantment") else {
            return Ok(0);
        };
        let level = Self::int(ctx, "level").unwrap_or(1);
        let Some(def) = self.stations().enchantments.get(id) else {
            return Err(err(
                "argument.resource.not_found",
                &[id, &"minecraft:enchantment"],
            ));
        };
        let max = def.max_level as i32;
        let targets = self.entities(lp, ctx, "targets", false)?;
        if level > max {
            return Err(err("commands.enchant.failed.level", &[&level, &max]));
        }
        let level = level as u32; // The command's integer argument starts at zero.
        let single = targets.len() == 1;
        let mut tracker = Tracker::default();
        for t in targets {
            let changed = match t {
                Target::Player | Target::Guest(_) => self.for_player(lp, t, |g, lp| {
                    g.enchant_main_hand(lp, Target::Player, id, level, single)
                }),
                Target::Mob(_) | Target::Stand(_) | Target::Dragon(_) => {
                    self.in_target_level(lp, t, |g, lp| {
                        g.enchant_main_hand(lp, t, id, level, single)
                    })
                }
                _ if single => {
                    let name = self
                        .in_target_level(lp, t, |g, lp| g.target_name(lp, t))
                        .unwrap_or_else(|| self.target_name(lp, t));
                    return Err(err("commands.enchant.failed.entity", &[&name.plain()]));
                }
                _ => None,
            };
            tracker.track(t, i32::from(changed.transpose()?.unwrap_or(false)));
        }
        let (name, curse) = self.stations().enchantments.full_name(id, level);
        let style = Style {
            color: Some(if curse { text::RED } else { text::GRAY }),
            ..Style::default()
        };
        let full = Text::styled(name, style);
        if tracker.total == 0 {
            return Err(err("commands.enchant.failed", &[]));
        }
        let message = match tracker.only_nonzero() {
            Some((one, _)) if tracker.nonzero_count() == 1 => {
                let target = if one.is_player() {
                    self.target_name(lp, one)
                } else {
                    self.in_target_level(lp, one, |g, lp| g.target_name(lp, one))
                        .unwrap_or_else(|| self.target_name(lp, one))
                };
                Text::translate("commands.enchant.success.single", &[full, target])
            }
            _ => Text::translate(
                "commands.enchant.success.multiple",
                &texts(&[full, Text::literal(tracker.nonzero_count().to_string())]),
            ),
        };
        self.feedback(lp, message);
        Ok(tracker.total)
    }

    /// Change components in the hand itself, without an equip event. The next
    /// inventory and equipment syncs publish the updated stack as usual.
    pub(in crate::game::server_side) fn enchant_main_hand(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        id: &str,
        level: u32,
        single: bool,
    ) -> R<bool> {
        let stack = match t {
            // Include enchantments kept in the mob's gear as well as in the stack.
            Target::Mob(id) => {
                super::body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.mobs, id)
                    .and_then(|m| sunrise_sim::mobs::finalize::item_stack(m, MAINHAND))
            }
            _ => self
                .equipment_stack_for(lp, t, EquipmentSlot::MainHand)
                .map(|stack| stack.project().into_owned()),
        };
        let Some(mut stack) = stack.filter(|s| s.count != 0 && &*s.item != "minecraft:air") else {
            return if single {
                Err(err(
                    "commands.enchant.failed.itemless",
                    &[&self.target_name(lp, t).plain()],
                ))
            } else {
                Ok(false)
            };
        };
        let enchantments = &self.stations().enchantments;
        if !enchantments.can_enchant(self.items(), id, &stack.item)
            || !stack
                .crafting_enchantments()
                .iter()
                .all(|(other, _)| enchantments.compatible(other, id))
        {
            return if single {
                Err(err(
                    "commands.enchant.failed.incompatible",
                    &[&self.common.stack_hover_name(&stack)],
                ))
            } else {
                Ok(false)
            };
        }
        stack.enchant(id, level);
        match t {
            Target::Player => lp.common.pl.inventory[lp.common.pl.selected] = Some(stack),
            Target::Mob(id) => {
                let lv = &mut lp.common.lv;
                let Some(mob) = super::body_by_id_mut(&lv.store, &mut lv.bodies.mobs, id) else {
                    return Ok(false);
                };
                mob.set_equipment_stack(MAINHAND, Some(stack));
            }
            Target::Stand(id) => {
                let lv = &mut lp.common.lv;
                let Some(stand) = super::body_by_id_mut(&lv.store, &mut lv.bodies.armor_stands, id)
                else {
                    return Ok(false);
                };
                stand.equipment[MAINHAND] = Some(stack);
            }
            Target::Dragon(id) => {
                let lv = &mut lp.common.lv;
                let Some(dragon) = super::body_by_id_mut(&lv.store, &mut lv.bodies.dragons, id)
                else {
                    return Ok(false);
                };
                dragon.equipment[MAINHAND] = Some(stack);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// `EffectCommands.giveEffect` (26.4): every effect of the
    /// resource-or-tag is tried on every target, each success counting
    /// toward that target's tracked value.
    pub(in crate::game::server_side) fn cmd_effect_give(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let effects = self.effect_args(ctx)?;
        if effects.is_empty() {
            return Err(err("commands.effect.no_effects", &[]));
        }
        let seconds = if ctx.has("infinite") {
            Some(-1)
        } else {
            Self::int(ctx, "seconds")
        };
        let amplifier = Self::int(ctx, "amplifier").unwrap_or(0);
        let particles = !matches!(ctx.get("hideParticles"), Some(Arg::Bool(true)));
        let source = self.source_entity(lp).and_then(|t| {
            let id = match t {
                Target::Player => self.own_entity_id(lp) as u32,
                other => self.network_entity_id(lp, other)? as u32,
            };
            self.entity(lp, id)
        });
        let mut tracker = Tracker::default();
        for t in self.living_targets(lp, ctx)? {
            let mut applied = 0;
            for effect in &effects {
                // computeDurationInTicks
                let duration = match seconds {
                    Some(s) if effect.instant => s,
                    Some(-1) => -1,
                    Some(s) => s * 20,
                    None if effect.instant => 1,
                    None => 600,
                };
                // `new MobEffectInstance(effect, duration, amplifier, false, particles)`.
                let instance = EffectInstance::new(effect.id, duration, amplifier)
                    .with_flags(false, particles);
                let changed = match t {
                    Target::Player | Target::Guest(_) => self
                        .for_player(lp, t, |g, lp| {
                            g.add_player_effect_from(lp, instance, source)
                        })
                        .unwrap_or(false),
                    Target::Mob(id) => self.add_mob_effect(lp, id, instance, source),
                    _ => false,
                };
                if changed {
                    applied += 1;
                }
            }
            tracker.track(t, applied);
        }
        if tracker.total == 0 {
            // `ERROR_DISPATCH_GIVE` over every tracked target, with the
            // requested effect count as its argument.
            let requested = effects.len();
            return Err(CommandError::new(if tracker.tracked.len() == 1 {
                Text::translate(
                    "commands.effect.give.failed.single",
                    &[
                        Text::literal(requested.to_string()),
                        self.target_name(lp, tracker.tracked[0].0),
                    ],
                )
            } else {
                Text::translate(
                    "commands.effect.give.failed.multiple",
                    &texts(&[
                        Text::literal(requested.to_string()),
                        Text::literal(tracker.tracked.len().to_string()),
                    ]),
                )
            }));
        }
        // The success messages report effect counts now (26.4): the total
        // applied, and the one (single) or number of (multiple) targets
        // that received any.
        let message = match tracker.only_nonzero() {
            Some((one, value)) if tracker.nonzero_count() == 1 => Text::translate(
                "commands.effect.give.success.single",
                &[Text::literal(value.to_string()), self.target_name(lp, one)],
            ),
            _ => Text::translate(
                "commands.effect.give.success.multiple",
                &texts(&[
                    Text::literal(tracker.total.to_string()),
                    Text::literal(tracker.nonzero_count().to_string()),
                ]),
            ),
        };
        self.feedback(lp, message);
        Ok(tracker.total)
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
