use super::state::Room;
use crate::replication::{Batch, messages, mirror::ClientActorMirror};
use crate::transport;
use halcyon_protocol::RecommendedBuildPath;
use halcyon_protocol::draft::DraftBuildPath;
use halcyon_sim::{BasicItem, HeldItem, Kind, Purchase};

impl Room {
    pub(crate) fn buy(&mut self, i: usize, actor: u32, item: u32) -> Batch {
        let Some(offer) = BasicItem::from_template(item) else {
            return vec![];
        };
        let actor_id = self.world.entities[i].id;
        let Ok(receipt) = self.world.try_purchase(actor_id, offer) else {
            return vec![];
        };
        if let Some(receipt) = receipt {
            self.commit_purchase(i, actor, item, receipt)
        } else if self.legacy_aral() && self.seats[i].world_actor_written {
            let ack = vec![
                halcyon_protocol::BuyItemBody { actor, item }.encode(),
                halcyon_protocol::RejectBuyItemBody.encode(),
            ];
            self.broadcast_shop_transaction(i, |_, _| ack.clone())
        } else {
            vec![]
        }
    }

    pub(crate) fn quick_buy(&mut self, i: usize, target_or_slot: u32) -> Batch {
        let Some(actor_id) = self
            .world
            .entities
            .get(i)
            .filter(|e| e.kind == Kind::Hero)
            .map(|e| e.id)
        else {
            return vec![];
        };
        let wire_actor = u32::from(messages::wire_id(actor_id));
        if let Some(target) = BasicItem::from_template(target_or_slot) {
            return self.quick_buy_target(i, actor_id, wire_actor, target);
        }
        let path = match target_or_slot {
            0 => Some(RecommendedBuildPath::Slot0),
            1 => Some(RecommendedBuildPath::Slot1),
            2 => Some(RecommendedBuildPath::Slot2),
            u32::MAX => self.seats[i].recommended_path,
            _ => return vec![],
        }
        .or(self.seats[i].recommended_path)
        .or_else(|| {
            self.picks
                .get(i)
                .and_then(|p| DraftBuildPath::from_wire(p.preferences.build_raw()))
                .map(|b| match b {
                    DraftBuildPath::Weapon => RecommendedBuildPath::Slot0,
                    DraftBuildPath::Crystal => RecommendedBuildPath::Slot1,
                    DraftBuildPath::Utility => RecommendedBuildPath::Slot2,
                })
        })
        .unwrap_or(RecommendedBuildPath::Slot0);
        let build = recommended_items(path);
        for &target in build {
            if !self.world.entities[i]
                .inventory
                .iter()
                .any(|h| h.kind == target)
            {
                let batch = self.quick_buy_target(i, actor_id, wire_actor, target);
                if !batch.is_empty() {
                    return batch;
                }
            }
        }
        vec![]
    }

    fn quick_buy_target(
        &mut self,
        i: usize,
        actor_id: u32,
        wire_actor: u32,
        target: BasicItem,
    ) -> Batch {
        match self.world.try_purchase(actor_id, target) {
            Ok(Some(receipt)) => self.commit_purchase(i, wire_actor, target.template(), receipt),
            Err(_) => vec![],
            Ok(None) => {
                let mut consumed = Vec::new();
                self.quick_buy_components(i, actor_id, wire_actor, target, &mut consumed)
            }
        }
    }

    fn quick_buy_components(
        &mut self,
        i: usize,
        actor_id: u32,
        wire_actor: u32,
        target: BasicItem,
        consumed: &mut Vec<HeldItem>,
    ) -> Batch {
        for &part in item_components(target) {
            if let Some(&held) = self.world.entities[i]
                .inventory
                .iter()
                .find(|h| h.kind == part && !consumed.contains(h))
            {
                consumed.push(held);
                continue;
            }
            match self.world.try_purchase(actor_id, part) {
                Ok(Some(receipt)) => {
                    return self.commit_purchase(i, wire_actor, part.template(), receipt);
                }
                Err(_) => return vec![],
                Ok(None) => {
                    let sub = self.quick_buy_components(i, actor_id, wire_actor, part, consumed);
                    if !sub.is_empty() {
                        return sub;
                    }
                }
            }
        }
        vec![]
    }

    fn commit_purchase(&mut self, i: usize, actor: u32, item: u32, receipt: Purchase) -> Batch {
        self.broadcast_shop_transaction(i, |world, mirror| {
            let mut ack = vec![halcyon_protocol::BuyItemBody { actor, item }.encode()];
            messages::append_purchase_for(&mut ack, world, &receipt, true, Some(mirror));
            ack
        })
    }

    /// Answer the acting seat and send the same transaction to every client
    /// that knows or sees its hero, and to all observers.
    pub(crate) fn broadcast_shop_transaction(
        &mut self,
        i: usize,
        build: impl Fn(&halcyon_sim::World, &ClientActorMirror) -> Batch,
    ) -> Batch {
        let witnesses = self.shop_witnesses(i);
        let tick = self.world.tick;
        let project = |mirror: &mut ClientActorMirror| {
            let ack = build(&self.world, mirror);
            mirror.observe_batch_with_world(&ack, tick, &self.world);
            ack
        };
        let ack = project(&mut self.scene_views[i].mirror);
        for j in witnesses {
            if let Some(peer) = self.seats[j].gameplay_peer() {
                let batch = project(&mut self.scene_views[j].mirror);
                peer.send(transport::Delivery::Private(batch));
            }
        }
        self.observers
            .retain(|_, observer| observer.project_and_send(tick, project));
        ack
    }

    /// Other seats that receive seat `i`'s shop transactions immediately.
    pub(crate) fn shop_witnesses(&self, i: usize) -> Vec<usize> {
        let actor_id = self.world.entities[i].id;
        self.seats
            .iter()
            .enumerate()
            .filter(|&(j, seat)| {
                let team = self.world.entities[j].team;
                // Both teams see shop transactions for declared scoreboard heroes.
                // The seven ARAL streams include enemy grants at the starting pads.
                let declared = self.scene_views.get(j).is_some_and(|v| v.knows(actor_id));
                let visible = self.visible[team as usize].contains(&actor_id)
                    && self.world.visible_index(team, i);
                j != i && (declared || visible) && seat.gameplay_peer().is_some()
            })
            .map(|(j, _)| j)
            .collect()
    }
}

fn recommended_items(path: RecommendedBuildPath) -> &'static [BasicItem] {
    use BasicItem::*;
    match path {
        RecommendedBuildPath::Slot0 | RecommendedBuildPath::NoBuildPath => {
            &[Sorrowblade, BreakingPoint, TyrantsMonocle, JourneyBoots]
        }
        RecommendedBuildPath::Slot1 => &[Shatterglass, BrokenMyth, EveOfHarvest, HalcyonChargers],
        RecommendedBuildPath::Slot2 => &[FountainOfRenewal, Crucible, AtlasPauldron, WarTreads],
    }
}

fn item_components(kind: BasicItem) -> &'static [BasicItem] {
    use BasicItem::*;
    match kind {
        HeavySteel | SixSins | PiercingSpear => &[WeaponBlade],
        BlazingSalvo => &[SwiftShooter],
        Chronograph | ScoutPak => &[Hourglass],
        TravelBoots => &[SprintBoots],
        AlternatingCurrent => &[BlazingSalvo, HeavyPrism],
        StormguardBanner | ReflexBlock | Lifespring | Flaregun | Dragonheart
        | DragonbloodContract | ProtectorContract => &[Oakheart],
        EclipsePrism | HeavyPrism | PiercingShard => &[CrystalBit],
        Sorrowblade => &[SixSins, HeavySteel],
        Shatterglass | DragonsEye => &[EclipsePrism, HeavyPrism],
        CoatOfPlates | AtlasPauldron => &[LightArmor],
        MetalJacket => &[CoatOfPlates],
        VoidBattery => &[EnergyBattery],
        Clockwork => &[Chronograph, VoidBattery],
        SerpentMask => &[HeavySteel, BarbedNeedle],
        Frostburn | Spellfire => &[HeavyPrism, EclipsePrism],
        FountainOfRenewal => &[Warmail, Lifespring],
        Crucible => &[ReflexBlock, Dragonheart],
        JourneyBoots | TeleportBoots => &[TravelBoots],
        HalcyonChargers => &[TravelBoots, VoidBattery],
        Aftershock => &[Chronograph, EclipsePrism],
        WarTreads => &[Dragonheart, TravelBoots],
        BarbedNeedle => &[BookOfEulogies],
        KineticShield => &[LightShield],
        BreakingPoint => &[HeavySteel, BlazingSalvo],
        EveOfHarvest => &[VoidBattery, HeavyPrism],
        Contraption => &[Chronograph, Flaregun],
        Stormcrown => &[StormguardBanner, Chronograph],
        PoisonedShiv => &[BlazingSalvo, BarbedNeedle],
        Spellsword => &[HeavySteel, SixSins, Chronograph],
        SlumberingHusk => &[KineticShield, CoatOfPlates],
        Warmail => &[LightArmor, LightShield],
        SeraphicShell => &[KineticShield, ReflexBlock],
        Bonesaw => &[BlazingSalvo, PiercingSpear],
        BrokenMyth => &[PiercingShard, EclipsePrism],
        Pulseweave => &[Dragonheart, Lifespring],
        LuckyStrike => &[MinionsFoot],
        TyrantsMonocle => &[SixSins, LuckyStrike],
        Aegis => &[Warmail, ReflexBlock],
        CapacitorPlate => &[Dragonheart, Warmail],
        RooksDecree => &[ProtectorContract, Warmail],
        ScoutTuff => &[FlareLoader],
        Shiversteel => &[DragonbloodContract, BlazingSalvo],
        SuperScout2000 => &[ScoutTuff, ScoutPak],
        TensionBow => &[SixSins, PiercingSpear],
        TornadoTrigger => &[BlazingSalvo, LuckyStrike],
        NullwaveGauntlet => &[Dragonheart, Chronograph],
        WeaponBlade | LightArmor | LightShield | Oakheart | EnergyBattery | CrystalBit
        | SwiftShooter | Hourglass | SprintBoots | BookOfEulogies | MinionsFoot
        | CrystalInfusion | WeaponInfusion | Flare | FlareLoader | ScoutTrap
        | IronguardContract | MinionCandy | HalcyonPotion => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_buy_component_recipes_cover_new_items() {
        assert_eq!(
            item_components(BasicItem::NullwaveGauntlet),
            &[BasicItem::Dragonheart, BasicItem::Chronograph]
        );
        for leaf in [
            BasicItem::IronguardContract,
            BasicItem::MinionCandy,
            BasicItem::HalcyonPotion,
        ] {
            assert!(item_components(leaf).is_empty());
        }
    }
}
