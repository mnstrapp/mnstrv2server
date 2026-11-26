//! Pure battle rules: turn resolution, rewards and who plays next.
//!
//! These functions only change the in-memory mnstrs they are given. Saving
//! the results is up to the caller.

use crate::{
    battle::{defend, magic, physical},
    models::{battle::Battle, generated::level_xp::XP_FOR_LEVEL, mnstr::Mnstr},
    proto::{BattleRewards, BattleTurnAction, TurnResult},
};

/// Coins the loser always gets.
pub const LOSER_COINS: i32 = 5;

fn decrement(value: &mut i32) {
    *value = (*value - 1).max(0);
}

/// A physical attack from `actor` on `target`.
pub fn resolve_attack(actor: &mut Mnstr, target: &mut Mnstr) -> TurnResult {
    let (hit, damage) = physical::attack(actor, target);
    // Attacking wears both mnstrs down a little more on top of the roll's own
    // costs, as the WebSocket battle did.
    decrement(&mut actor.current_attack);
    decrement(&mut actor.current_speed);
    decrement(&mut target.current_defense);
    decrement(&mut target.current_intelligence);
    attack_result(actor, BattleTurnAction::Attack, hit, damage)
}

/// A magic attack from `actor` on `target`.
pub fn resolve_magic(actor: &mut Mnstr, target: &mut Mnstr) -> TurnResult {
    let (hit, damage) = magic::attack(actor, target);
    attack_result(actor, BattleTurnAction::Magic, hit, damage)
}

/// `actor` rests to restore defense.
pub fn resolve_defend(actor: &mut Mnstr) -> TurnResult {
    let defense = defend::rest(actor);
    TurnResult {
        actor_user_id: actor.user_id.clone(),
        actor_mnstr_id: actor.id.clone(),
        action: BattleTurnAction::Defend as i32,
        hit: false,
        missed: false,
        damage: 0,
        defense,
    }
}

fn attack_result(actor: &Mnstr, action: BattleTurnAction, hit: bool, damage: i32) -> TurnResult {
    TurnResult {
        actor_user_id: actor.user_id.clone(),
        actor_mnstr_id: actor.id.clone(),
        action: action as i32,
        hit,
        missed: !hit,
        damage: if hit { damage } else { 0 },
        defense: 0,
    }
}

/// Rewards for the winner and loser, based on the losing mnstr's level.
pub fn rewards(loser_mnstr: &Mnstr) -> (BattleRewards, BattleRewards) {
    let last_level = XP_FOR_LEVEL.len() - 1;
    let next_level = (loser_mnstr.current_level.max(0) as usize + 1).min(last_level);
    let xp_to_next_level = XP_FOR_LEVEL[next_level] as f64;
    let winner = BattleRewards {
        xp_awarded: (xp_to_next_level / 4.0).floor() as i32,
        coins_awarded: loser_mnstr.coins(),
    };
    let loser = BattleRewards {
        xp_awarded: (xp_to_next_level / 8.0).floor() as i32,
        coins_awarded: LOSER_COINS,
    };
    (winner, loser)
}

/// Whether `user_id` is one of the two players in `battle`.
pub fn is_player(battle: &Battle, user_id: &str) -> bool {
    battle.challenger_id == user_id || battle.opponent_id == user_id
}

/// The other player in `battle`.
pub fn other_player(battle: &Battle, user_id: &str) -> String {
    if battle.challenger_id == user_id {
        battle.opponent_id.clone()
    } else {
        battle.challenger_id.clone()
    }
}

/// Picks who acts first.
pub fn first_turn(battle: &Battle, challenger_first: bool) -> String {
    if challenger_first {
        battle.challenger_id.clone()
    } else {
        battle.opponent_id.clone()
    }
}

/// Resets a mnstr's battle stats to their maximums.
pub fn restore(mnstr: &mut Mnstr) {
    mnstr.current_health = mnstr.max_health;
    mnstr.current_attack = mnstr.max_attack;
    mnstr.current_defense = mnstr.max_defense;
    mnstr.current_speed = mnstr.max_speed;
    mnstr.current_intelligence = mnstr.max_intelligence;
    mnstr.current_magic = mnstr.max_magic;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mnstr(id: &str, user_id: &str) -> Mnstr {
        let mut mnstr = Mnstr::new(user_id.to_string(), None, None, format!("qr-{id}"));
        mnstr.id = id.to_string();
        mnstr
    }

    fn battle() -> Battle {
        let mut battle = Battle::new(
            "challenger".to_string(),
            "Challenger".to_string(),
            "opponent".to_string(),
            "Opponent".to_string(),
        );
        battle.id = "battle".to_string();
        battle
    }

    #[test]
    fn attack_reports_hit_or_miss_and_never_goes_negative() {
        for _ in 0..200 {
            let mut actor = mnstr("a", "challenger");
            let mut target = mnstr("b", "opponent");
            let health_before = target.current_health;
            let result = resolve_attack(&mut actor, &mut target);
            assert_eq!(result.action, BattleTurnAction::Attack as i32);
            assert_eq!(result.actor_user_id, "challenger");
            assert_eq!(result.actor_mnstr_id, "a");
            assert_ne!(result.hit, result.missed);
            assert_eq!(target.current_health, health_before - result.damage);
            assert!(target.current_health >= 0);
            if result.missed {
                assert_eq!(result.damage, 0);
            }
            for value in [
                actor.current_attack,
                actor.current_speed,
                target.current_defense,
                target.current_intelligence,
            ] {
                assert!(value >= 0);
            }
        }
    }

    #[test]
    fn attack_wears_down_stats() {
        let mut actor = mnstr("a", "challenger");
        let mut target = mnstr("b", "opponent");
        resolve_attack(&mut actor, &mut target);
        assert_eq!(actor.current_attack, actor.max_attack - 2);
        assert_eq!(actor.current_speed, actor.max_speed - 2);
        assert_eq!(target.current_defense, target.max_defense - 2);
        assert_eq!(target.current_intelligence, target.max_intelligence - 2);
    }

    #[test]
    fn magic_reports_hit_or_miss() {
        for _ in 0..200 {
            let mut actor = mnstr("a", "challenger");
            let mut target = mnstr("b", "opponent");
            let result = resolve_magic(&mut actor, &mut target);
            assert_eq!(result.action, BattleTurnAction::Magic as i32);
            assert_ne!(result.hit, result.missed);
            assert!(target.current_health >= 0);
            assert!(actor.current_magic >= 0);
        }
    }

    #[test]
    fn defend_restores_defense_up_to_max() {
        let mut actor = mnstr("a", "challenger");
        actor.current_defense = 0;
        let result = resolve_defend(&mut actor);
        assert_eq!(result.action, BattleTurnAction::Defend as i32);
        assert!(result.defense > 0);
        assert!(actor.current_defense > 0);
        assert!(actor.current_defense <= actor.max_defense);
        assert!(actor.current_intelligence <= actor.max_intelligence);
    }

    #[test]
    fn rewards_follow_loser_level() {
        let mut loser = mnstr("b", "opponent");
        loser.current_level = 1;
        let (winner, loser_rewards) = rewards(&loser);
        let xp = XP_FOR_LEVEL[2] as f64;
        assert_eq!(winner.xp_awarded, (xp / 4.0).floor() as i32);
        assert_eq!(loser_rewards.xp_awarded, (xp / 8.0).floor() as i32);
        assert_eq!(winner.coins_awarded, loser.coins());
        assert_eq!(loser_rewards.coins_awarded, LOSER_COINS);
    }

    #[test]
    fn rewards_cap_at_last_level() {
        let mut loser = mnstr("b", "opponent");
        loser.current_level = 500;
        let (winner, _) = rewards(&loser);
        let xp = XP_FOR_LEVEL[XP_FOR_LEVEL.len() - 1] as f64;
        assert_eq!(winner.xp_awarded, (xp / 4.0).floor() as i32);
    }

    #[test]
    fn players_and_turns() {
        let battle = battle();
        assert!(is_player(&battle, "challenger"));
        assert!(is_player(&battle, "opponent"));
        assert!(!is_player(&battle, "someone"));
        assert_eq!(other_player(&battle, "challenger"), "opponent");
        assert_eq!(other_player(&battle, "opponent"), "challenger");
        assert_eq!(first_turn(&battle, true), "challenger");
        assert_eq!(first_turn(&battle, false), "opponent");
    }

    #[test]
    fn restore_resets_stats() {
        let mut m = mnstr("a", "challenger");
        m.current_health = 1;
        m.current_attack = 0;
        m.current_magic = 0;
        restore(&mut m);
        assert_eq!(m.current_health, m.max_health);
        assert_eq!(m.current_attack, m.max_attack);
        assert_eq!(m.current_magic, m.max_magic);
    }
}
