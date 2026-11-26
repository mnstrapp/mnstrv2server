//! Conversions between battle models and their protobuf messages.

use uuid::Uuid;

use crate::{
    models::{
        battle::Battle,
        battle_status::{BattleStatus, BattleStatusState},
        mnstr::Mnstr,
    },
    proto::{
        BattleEvent, BattlePhase, BattlePlayer, BattleState, BattleStatus as GrpcBattleStatus,
        BattleStatusState as GrpcBattleStatusState, battle_event::Payload,
    },
};

pub fn status_state_to_grpc(state: &BattleStatusState) -> GrpcBattleStatusState {
    match state {
        BattleStatusState::InQueue => GrpcBattleStatusState::InQueue,
        BattleStatusState::InBattle => GrpcBattleStatusState::InBattle,
        BattleStatusState::Watching => GrpcBattleStatusState::Watching,
    }
}

pub fn status_to_grpc(status: &BattleStatus) -> GrpcBattleStatus {
    GrpcBattleStatus {
        id: status.id.clone(),
        user_id: status.user_id.clone(),
        display_name: status.display_name.clone(),
        opponent_id: status.opponent_id.clone(),
        opponent_name: status.opponent_name.clone(),
        battle_id: status.battle_id.clone(),
        status: status_state_to_grpc(&status.status) as i32,
    }
}

/// The lobby list for `requester_id`: everyone else, one entry per player.
pub fn lobby_for(requester_id: &str, statuses: &[BattleStatus]) -> Vec<GrpcBattleStatus> {
    let mut seen = std::collections::HashSet::new();
    statuses
        .iter()
        .filter(|status| status.user_id != requester_id)
        .filter(|status| seen.insert(status.user_id.clone()))
        .map(status_to_grpc)
        .collect()
}

pub fn player(user_id: &str, display_name: &str) -> BattlePlayer {
    BattlePlayer {
        user_id: user_id.to_string(),
        display_name: display_name.to_string(),
    }
}

/// The phase a battle is in, judged from its stored fields.
pub fn phase_of(battle: &Battle) -> BattlePhase {
    if battle.winner_id.is_some() {
        BattlePhase::Ended
    } else if battle.challenger_mnstr_id.is_some() && battle.opponent_mnstr_id.is_some() {
        BattlePhase::InProgress
    } else {
        BattlePhase::ChoosingMnstrs
    }
}

/// Everything a client needs to draw a battle.
pub struct StateParts<'a> {
    pub challenger_mnstr: Option<&'a Mnstr>,
    pub opponent_mnstr: Option<&'a Mnstr>,
    pub challenger_mnstrs: &'a [Mnstr],
    pub opponent_mnstrs: &'a [Mnstr],
    pub turn_user_id: Option<String>,
}

pub fn battle_state(battle: &Battle, parts: StateParts<'_>) -> BattleState {
    BattleState {
        battle_id: battle.id.clone(),
        phase: phase_of(battle) as i32,
        challenger: Some(player(&battle.challenger_id, &battle.challenger_name)),
        opponent: Some(player(&battle.opponent_id, &battle.opponent_name)),
        challenger_mnstr: parts.challenger_mnstr.map(Mnstr::to_grpc),
        opponent_mnstr: parts.opponent_mnstr.map(Mnstr::to_grpc),
        challenger_mnstrs: parts.challenger_mnstrs.iter().map(Mnstr::to_grpc).collect(),
        opponent_mnstrs: parts.opponent_mnstrs.iter().map(Mnstr::to_grpc).collect(),
        turn_user_id: parts.turn_user_id.unwrap_or_default(),
    }
}

/// Wraps a payload in an event with a fresh id.
pub fn event(payload: Payload) -> BattleEvent {
    BattleEvent {
        id: Uuid::new_v4().to_string(),
        payload: Some(payload),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(id: &str, user_id: &str, state: BattleStatusState) -> BattleStatus {
        let mut status = BattleStatus::new(
            user_id.to_string(),
            format!("Name {user_id}"),
            None,
            None,
            None,
            state,
        );
        status.id = id.to_string();
        status
    }

    fn battle() -> Battle {
        let mut battle = Battle::new(
            "c".to_string(),
            "Challenger".to_string(),
            "o".to_string(),
            "Opponent".to_string(),
        );
        battle.id = "battle".to_string();
        battle
    }

    #[test]
    fn status_converts_all_fields() {
        let mut model = status("s1", "u1", BattleStatusState::InBattle);
        model.opponent_id = Some("u2".to_string());
        model.opponent_name = Some("Two".to_string());
        model.battle_id = Some("b".to_string());
        let grpc = status_to_grpc(&model);
        assert_eq!(grpc.id, "s1");
        assert_eq!(grpc.user_id, "u1");
        assert_eq!(grpc.display_name, "Name u1");
        assert_eq!(grpc.opponent_id.as_deref(), Some("u2"));
        assert_eq!(grpc.opponent_name.as_deref(), Some("Two"));
        assert_eq!(grpc.battle_id.as_deref(), Some("b"));
        assert_eq!(grpc.status, GrpcBattleStatusState::InBattle as i32);
    }

    #[test]
    fn status_states_map() {
        assert_eq!(
            status_state_to_grpc(&BattleStatusState::InQueue),
            GrpcBattleStatusState::InQueue
        );
        assert_eq!(
            status_state_to_grpc(&BattleStatusState::Watching),
            GrpcBattleStatusState::Watching
        );
    }

    #[test]
    fn lobby_skips_requester_and_duplicates() {
        let statuses = vec![
            status("1", "me", BattleStatusState::InQueue),
            status("2", "a", BattleStatusState::InQueue),
            status("3", "a", BattleStatusState::InBattle),
            status("4", "b", BattleStatusState::InQueue),
        ];
        let lobby = lobby_for("me", &statuses);
        let ids: Vec<_> = lobby.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["2", "4"]);
    }

    #[test]
    fn phase_follows_battle_fields() {
        let mut battle = battle();
        assert_eq!(phase_of(&battle), BattlePhase::ChoosingMnstrs);
        battle.challenger_mnstr_id = Some("m1".to_string());
        assert_eq!(phase_of(&battle), BattlePhase::ChoosingMnstrs);
        battle.opponent_mnstr_id = Some("m2".to_string());
        assert_eq!(phase_of(&battle), BattlePhase::InProgress);
        battle.winner_id = Some("c".to_string());
        assert_eq!(phase_of(&battle), BattlePhase::Ended);
    }

    #[test]
    fn battle_state_carries_players_mnstrs_and_turn() {
        let battle = battle();
        let mut mnstr = Mnstr::new(
            "c".to_string(),
            Some("Zap".to_string()),
            None,
            "qr".to_string(),
        );
        mnstr.id = "m1".to_string();
        let list = vec![mnstr.clone()];
        let state = battle_state(
            &battle,
            StateParts {
                challenger_mnstr: Some(&mnstr),
                opponent_mnstr: None,
                challenger_mnstrs: &list,
                opponent_mnstrs: &[],
                turn_user_id: Some("o".to_string()),
            },
        );
        assert_eq!(state.battle_id, "battle");
        assert_eq!(state.challenger.unwrap().display_name, "Challenger");
        assert_eq!(state.opponent.unwrap().user_id, "o");
        assert_eq!(state.challenger_mnstr.unwrap().id, "m1");
        assert!(state.opponent_mnstr.is_none());
        assert_eq!(state.challenger_mnstrs.len(), 1);
        assert_eq!(state.turn_user_id, "o");
        assert_eq!(state.phase, BattlePhase::ChoosingMnstrs as i32);
    }

    #[test]
    fn events_get_unique_ids() {
        let payload = || {
            Payload::Error(crate::proto::BattleError {
                message: "x".to_string(),
                battle_id: None,
            })
        };
        let a = event(payload());
        let b = event(payload());
        assert_ne!(a.id, b.id);
        assert!(a.payload.is_some());
    }
}
