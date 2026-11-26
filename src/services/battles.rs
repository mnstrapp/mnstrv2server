//! The gRPC battle service. It replaces the `/ws/battle_queue` WebSocket.
//!
//! Players hold one `Join` stream open for lobby and battle events and act
//! through unary calls. Events go through a [`BattleBroker`] so every server
//! instance sees them; each event names the players it is for.

use std::pin::Pin;

use futures::Stream;
use rand::prelude::*;
use tokio::sync::mpsc;
use tonic::{Request, Response, Status};
use uuid::Uuid;

use crate::{
    battle::{
        broker::{self, RoutedEvent, SharedBroker},
        convert::{self, StateParts},
        turns,
    },
    models::{
        battle::Battle,
        battle_log::{BattleLog, BattleLogAction},
        battle_status::{BattleStatus, BattleStatusState},
        mnstr::{Mnstr, MnstrOrderBy, MnstrOrderDirection},
        user::User,
    },
    proto::{
        AcceptChallengeRequest, AcceptChallengeResponse, BattleError, BattleEvent, BattlePhase,
        BattleState, BattleTurnAction, CancelChallengeRequest, CancelChallengeResponse,
        ChallengeAccepted, ChallengeCancelled, ChallengeReceived, ChallengeRejected,
        ChallengeRequest, ChallengeResponse, ChooseMnstrRequest, ChooseMnstrResponse,
        EscapeRequest, EscapeResponse, GameEnded, GameStarted, JoinBattleQueueRequest,
        LeaveBattleQueueRequest, LeaveBattleQueueResponse, ListBattlePlayersRequest,
        ListBattlePlayersResponse, MnstrChosen, PlayerJoined, PlayerLeft, PlayerStatusChanged,
        RejectChallengeRequest, RejectChallengeResponse, RejoinRequest, RejoinResponse, Rejoined,
        TurnRequest, TurnResponse, TurnResult, TurnTaken, battle_event::Payload,
        battle_service_server::BattleService,
    },
    services::helpers::get_user_from_token,
};

/// Events buffered per stream before a slow client is dropped.
const STREAM_BUFFER: usize = 64;

#[derive(Clone)]
pub struct BattleServiceImpl {
    broker: SharedBroker,
}

impl BattleServiceImpl {
    pub fn new(broker: SharedBroker) -> Self {
        Self { broker }
    }
}

type EventResult = Result<BattleEvent, Status>;

fn internal(context: &str, error: impl std::fmt::Debug) -> Status {
    println!("[BattleService] {context}: {error:?}");
    Status::internal(context.to_string())
}

async fn authenticate(token: &str) -> Result<User, Status> {
    get_user_from_token(token.to_string())
        .await
        .map_err(|_| Status::unauthenticated("Invalid session"))
}

async fn find_user(user_id: &str) -> Result<User, Status> {
    User::find_one(user_id.to_string(), false)
        .await
        .map_err(|_| Status::not_found("Player not found"))
}

async fn find_mnstr(mnstr_id: &str) -> Result<Mnstr, Status> {
    Mnstr::find_one(mnstr_id.to_string(), false)
        .await
        .map_err(|_| Status::not_found("Mnstr not found"))
}

async fn load_mnstrs(user_id: &str) -> Result<Vec<Mnstr>, Status> {
    Mnstr::find_all_by(
        vec![("user_id", user_id.to_string().into())],
        false,
        Option::<MnstrOrderBy>::None,
        Option::<MnstrOrderDirection>::None,
    )
    .await
    .map_err(|e| internal("Error loading mnstrs", e))
}

async fn statuses_for(user_id: &str) -> Vec<BattleStatus> {
    BattleStatus::find_all_by(vec![("user_id", user_id.to_string().into())])
        .await
        .unwrap_or_default()
}

/// Loads a battle the caller plays in.
async fn player_battle(battle_id: &str, user_id: &str) -> Result<Battle, Status> {
    let battle = Battle::find_one(battle_id.to_string())
        .await
        .map_err(|_| Status::not_found("Battle not found"))?;
    if !turns::is_player(&battle, user_id) {
        return Err(Status::permission_denied("You are not in this battle"));
    }
    Ok(battle)
}

fn require_active(battle: &Battle) -> Result<(), Status> {
    if battle.winner_id.is_some() {
        return Err(Status::failed_precondition("This battle has ended"));
    }
    Ok(())
}

/// Puts every status row of `user_id` into `state`, creating one if none exist.
async fn set_status(
    user: &User,
    state: BattleStatusState,
    opponent: Option<&User>,
    battle_id: Option<&str>,
) -> Result<Vec<BattleStatus>, Status> {
    let mut statuses = statuses_for(&user.id).await;
    if statuses.is_empty() {
        let mut status = BattleStatus::new(
            user.id.clone(),
            user.display_name.clone(),
            None,
            None,
            None,
            state.clone(),
        );
        if let Some(error) = status.create().await {
            return Err(internal("Error creating battle status", error));
        }
        statuses.push(status);
    }
    for status in statuses.iter_mut() {
        status.status = state.clone();
        status.opponent_id = opponent.map(|o| o.id.clone());
        status.opponent_name = opponent.map(|o| o.display_name.clone());
        status.battle_id = battle_id.map(str::to_string);
        if let Some(error) = status.update().await {
            return Err(internal("Error updating battle status", error));
        }
    }
    Ok(statuses)
}

impl BattleServiceImpl {
    async fn publish(&self, routed: RoutedEvent) {
        if let Err(error) = self.broker.publish(routed).await {
            println!("[BattleService] Error publishing battle event: {error:?}");
        }
    }

    async fn publish_status_changes(&self, statuses: &[BattleStatus]) {
        if let Some(status) = statuses.first() {
            let payload = Payload::PlayerStatusChanged(PlayerStatusChanged {
                status: Some(convert::status_to_grpc(status)),
            });
            self.publish(RoutedEvent::broadcast(convert::event(payload)))
                .await;
        }
    }

    async fn battle_state(
        &self,
        battle: &Battle,
        include_choices: bool,
    ) -> Result<BattleState, Status> {
        let challenger_mnstr = match &battle.challenger_mnstr_id {
            Some(id) => Some(find_mnstr(id).await?),
            None => None,
        };
        let opponent_mnstr = match &battle.opponent_mnstr_id {
            Some(id) => Some(find_mnstr(id).await?),
            None => None,
        };
        let (challenger_mnstrs, opponent_mnstrs) = if include_choices {
            (
                load_mnstrs(&battle.challenger_id).await?,
                load_mnstrs(&battle.opponent_id).await?,
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let turn_user_id = self
            .broker
            .turn(&battle.id)
            .await
            .map_err(|e| internal("Error reading turn", e))?;
        Ok(convert::battle_state(
            battle,
            StateParts {
                challenger_mnstr: challenger_mnstr.as_ref(),
                opponent_mnstr: opponent_mnstr.as_ref(),
                challenger_mnstrs: &challenger_mnstrs,
                opponent_mnstrs: &opponent_mnstrs,
                turn_user_id,
            },
        ))
    }

    /// Removes the player from the lobby and tells everyone.
    async fn leave(&self, user: &User, only_status_id: Option<&str>) {
        for mut status in statuses_for(&user.id).await {
            if only_status_id.is_some_and(|id| id != status.id) {
                continue;
            }
            if let Some(error) = status.delete().await {
                println!("[BattleService] Error deleting battle status: {error:?}");
            }
        }
        // Another stream for the same player may still be open.
        if only_status_id.is_some() && !statuses_for(&user.id).await.is_empty() {
            return;
        }
        let payload = Payload::PlayerLeft(PlayerLeft {
            player: Some(convert::player(&user.id, &user.display_name)),
        });
        self.publish(RoutedEvent::broadcast(convert::event(payload)))
            .await;
    }

    /// Settles a finished battle: winner, rewards, restored mnstrs and lobby.
    async fn end_game(
        &self,
        battle: &mut Battle,
        winner_id: &str,
        escaped: bool,
    ) -> Result<GameEnded, Status> {
        let loser_id = turns::other_player(battle, winner_id);
        let winner_is_challenger = battle.challenger_id == winner_id;
        let (winner_mnstr_id, loser_mnstr_id) = if winner_is_challenger {
            (
                battle.challenger_mnstr_id.clone(),
                battle.opponent_mnstr_id.clone(),
            )
        } else {
            (
                battle.opponent_mnstr_id.clone(),
                battle.challenger_mnstr_id.clone(),
            )
        };

        // Snapshot the state before stats are restored so clients can show
        // how the fight ended.
        let mut state = self.battle_state(battle, false).await?;

        battle.winner_id = Some(winner_id.to_string());
        battle.winner_mnstr_id = winner_mnstr_id.clone();
        if let Some(error) = battle.update().await {
            return Err(internal("Error updating battle", error));
        }
        state.phase = BattlePhase::Ended as i32;
        state.turn_user_id = String::new();

        let mut winner = find_user(winner_id).await?;
        let mut loser = find_user(&loser_id).await?;

        let mut game_ended = GameEnded {
            state: None,
            winner_id: winner_id.to_string(),
            loser_id: loser_id.clone(),
            winner_rewards: None,
            loser_rewards: None,
            escaped,
        };

        // Rewards need both mnstrs; escaping before choosing ends with none.
        if let (Some(winner_mnstr_id), Some(loser_mnstr_id)) = (winner_mnstr_id, loser_mnstr_id) {
            let mut winner_mnstr = find_mnstr(&winner_mnstr_id).await?;
            let mut loser_mnstr = find_mnstr(&loser_mnstr_id).await?;
            let (winner_rewards, loser_rewards) = turns::rewards(&loser_mnstr);

            let updates = [
                winner.update_xp(winner_rewards.xp_awarded).await,
                winner.add_coins(winner_rewards.coins_awarded).await,
                winner_mnstr.update_xp(winner_rewards.xp_awarded).await,
                loser.update_xp(loser_rewards.xp_awarded).await,
                loser.add_coins(loser_rewards.coins_awarded).await,
                loser_mnstr.update_xp(loser_rewards.xp_awarded).await,
            ];
            if let Some(error) = updates.into_iter().flatten().next() {
                return Err(internal("Error awarding battle rewards", error));
            }

            turns::restore(&mut winner_mnstr);
            turns::restore(&mut loser_mnstr);
            for mnstr in [&mut winner_mnstr, &mut loser_mnstr] {
                if let Some(error) = mnstr.update().await {
                    return Err(internal("Error restoring mnstr", error));
                }
            }

            game_ended.winner_rewards = Some(winner_rewards);
            game_ended.loser_rewards = Some(loser_rewards);
        }

        if let Err(error) = self.broker.clear_turn(&battle.id).await {
            println!("[BattleService] Error clearing turn: {error:?}");
        }

        // Both players go back to the lobby.
        for user in [&winner, &loser] {
            let statuses = set_status(user, BattleStatusState::InQueue, None, None).await?;
            self.publish_status_changes(&statuses).await;
        }

        game_ended.state = Some(state);
        let payload = Payload::GameEnded(game_ended.clone());
        self.publish(RoutedEvent::to(
            &[&battle.challenger_id, &battle.opponent_id],
            convert::event(payload),
        ))
        .await;
        Ok(game_ended)
    }

    async fn take_turn(
        &self,
        request: TurnRequest,
        action: BattleTurnAction,
    ) -> Result<TurnResponse, Status> {
        let user = authenticate(&request.token).await?;
        let mut battle = player_battle(&request.battle_id, &user.id).await?;
        require_active(&battle)?;
        let (Some(challenger_mnstr_id), Some(opponent_mnstr_id)) = (
            battle.challenger_mnstr_id.clone(),
            battle.opponent_mnstr_id.clone(),
        ) else {
            return Err(Status::failed_precondition(
                "Both players must choose a mnstr first",
            ));
        };

        let turn = self
            .broker
            .turn(&battle.id)
            .await
            .map_err(|e| internal("Error reading turn", e))?;
        if turn.as_deref().is_some_and(|turn| turn != user.id) {
            return Err(Status::failed_precondition("It is not your turn"));
        }

        let user_is_challenger = battle.challenger_id == user.id;
        let (actor_mnstr_id, target_mnstr_id) = if user_is_challenger {
            (challenger_mnstr_id, opponent_mnstr_id)
        } else {
            (opponent_mnstr_id, challenger_mnstr_id)
        };
        let mut actor = find_mnstr(&actor_mnstr_id).await?;
        let mut target = find_mnstr(&target_mnstr_id).await?;

        let result: TurnResult = match action {
            BattleTurnAction::Attack => turns::resolve_attack(&mut actor, &mut target),
            BattleTurnAction::Magic => turns::resolve_magic(&mut actor, &mut target),
            BattleTurnAction::Defend => turns::resolve_defend(&mut actor),
            BattleTurnAction::Unspecified => {
                return Err(Status::invalid_argument("Unknown battle action"));
            }
        };

        let log_action = match action {
            BattleTurnAction::Defend => BattleLogAction::Defended,
            _ if result.hit => BattleLogAction::Hit,
            _ => BattleLogAction::Missed,
        };
        let log_data = serde_json::json!({
            "hit": result.hit,
            "missed": result.missed,
            "damage": result.damage,
            "defense": result.defense,
        })
        .to_string();
        let mut log = BattleLog::new(
            battle.id.clone(),
            user.id.clone(),
            actor.id.clone(),
            log_action,
            log_data,
        );
        if let Some(error) = log.create().await {
            return Err(internal("Error creating battle log", error));
        }

        if let Some(error) = actor.update().await {
            return Err(internal("Error updating mnstr", error));
        }
        if action != BattleTurnAction::Defend
            && let Some(error) = target.update().await
        {
            return Err(internal("Error updating mnstr", error));
        }

        let next_turn = turns::other_player(&battle, &user.id);
        self.broker
            .set_turn(&battle.id, &next_turn)
            .await
            .map_err(|e| internal("Error saving turn", e))?;

        let state = self.battle_state(&battle, false).await?;
        let players = [battle.challenger_id.clone(), battle.opponent_id.clone()];
        let payload = Payload::TurnTaken(TurnTaken {
            result: Some(result.clone()),
            state: Some(state.clone()),
        });
        self.publish(RoutedEvent::to(
            &[&players[0], &players[1]],
            convert::event(payload),
        ))
        .await;

        let game_ended = if target.current_health <= 0 {
            Some(self.end_game(&mut battle, &user.id, false).await?)
        } else {
            None
        };

        Ok(TurnResponse {
            result: Some(result),
            state: Some(state),
            game_ended,
        })
    }
}

type JoinStream = Pin<Box<dyn Stream<Item = EventResult> + Send + 'static>>;

#[tonic::async_trait]
impl BattleService for BattleServiceImpl {
    type JoinStream = JoinStream;

    async fn join(
        &self,
        request: Request<JoinBattleQueueRequest>,
    ) -> Result<Response<Self::JoinStream>, Status> {
        let user = authenticate(&request.into_inner().token).await?;

        // Subscribe first so the player sees their own arrival.
        let events = self
            .broker
            .subscribe()
            .await
            .map_err(|e| internal("Error subscribing to battle events", e))?;

        let mut status = BattleStatus::new(
            user.id.clone(),
            user.display_name.clone(),
            None,
            None,
            None,
            BattleStatusState::InQueue,
        );
        if let Some(error) = status.create().await {
            return Err(internal("Error creating battle status", error));
        }
        let payload = Payload::PlayerJoined(PlayerJoined {
            status: Some(convert::status_to_grpc(&status)),
        });
        self.publish(RoutedEvent::broadcast(convert::event(payload)))
            .await;

        let (sender, receiver) = mpsc::channel::<EventResult>(STREAM_BUFFER);
        let service = self.clone();
        tokio::spawn(async move {
            broker::forward_events(&user.id, events, sender).await;
            // The client went away (or events stopped): leave the lobby.
            service.leave(&user, Some(&status.id)).await;
        });

        let stream = futures::stream::unfold(receiver, |mut receiver| async move {
            receiver.recv().await.map(|item| (item, receiver))
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn leave(
        &self,
        request: Request<LeaveBattleQueueRequest>,
    ) -> Result<Response<LeaveBattleQueueResponse>, Status> {
        let user = authenticate(&request.into_inner().token).await?;
        BattleServiceImpl::leave(self, &user, None).await;
        Ok(Response::new(LeaveBattleQueueResponse { success: true }))
    }

    async fn list_players(
        &self,
        request: Request<ListBattlePlayersRequest>,
    ) -> Result<Response<ListBattlePlayersResponse>, Status> {
        let user = authenticate(&request.into_inner().token).await?;
        let statuses = BattleStatus::find_all()
            .await
            .map_err(|e| internal("Error listing players", e))?;
        Ok(Response::new(ListBattlePlayersResponse {
            statuses: convert::lobby_for(&user.id, &statuses),
        }))
    }

    async fn challenge(
        &self,
        request: Request<ChallengeRequest>,
    ) -> Result<Response<ChallengeResponse>, Status> {
        let request = request.into_inner();
        let user = authenticate(&request.token).await?;
        if request.opponent_id == user.id {
            return Err(Status::invalid_argument("You cannot challenge yourself"));
        }
        let opponent = find_user(&request.opponent_id).await?;
        if statuses_for(&opponent.id).await.is_empty() {
            return Err(Status::failed_precondition(
                "That player is not in the lobby",
            ));
        }
        let challenge_id = Uuid::new_v4().to_string();
        let payload = Payload::ChallengeReceived(ChallengeReceived {
            challenge_id: challenge_id.clone(),
            challenger: Some(convert::player(&user.id, &user.display_name)),
            opponent: Some(convert::player(&opponent.id, &opponent.display_name)),
        });
        self.publish(RoutedEvent::to(&[&opponent.id], convert::event(payload)))
            .await;
        Ok(Response::new(ChallengeResponse { challenge_id }))
    }

    async fn cancel_challenge(
        &self,
        request: Request<CancelChallengeRequest>,
    ) -> Result<Response<CancelChallengeResponse>, Status> {
        let request = request.into_inner();
        let user = authenticate(&request.token).await?;
        let payload = Payload::ChallengeCancelled(ChallengeCancelled {
            challenge_id: request.challenge_id,
            challenger: Some(convert::player(&user.id, &user.display_name)),
        });
        self.publish(RoutedEvent::to(
            &[&request.opponent_id],
            convert::event(payload),
        ))
        .await;
        Ok(Response::new(CancelChallengeResponse { success: true }))
    }

    async fn accept_challenge(
        &self,
        request: Request<AcceptChallengeRequest>,
    ) -> Result<Response<AcceptChallengeResponse>, Status> {
        let request = request.into_inner();
        let user = authenticate(&request.token).await?;
        if request.challenger_id == user.id {
            return Err(Status::invalid_argument(
                "You cannot accept your own challenge",
            ));
        }
        let challenger = find_user(&request.challenger_id).await?;

        let mut battle = Battle::new(
            challenger.id.clone(),
            challenger.display_name.clone(),
            user.id.clone(),
            user.display_name.clone(),
        );
        if let Some(error) = battle.create().await {
            return Err(internal("Error creating battle", error));
        }

        for (player, opponent) in [(&challenger, &user), (&user, &challenger)] {
            let statuses = set_status(
                player,
                BattleStatusState::InBattle,
                Some(opponent),
                Some(&battle.id),
            )
            .await?;
            self.publish_status_changes(&statuses).await;
        }

        let state = self.battle_state(&battle, true).await?;

        let accepted = Payload::ChallengeAccepted(ChallengeAccepted {
            challenge_id: request.challenge_id,
            opponent: Some(convert::player(&user.id, &user.display_name)),
            battle_id: battle.id.clone(),
        });
        self.publish(RoutedEvent::to(&[&challenger.id], convert::event(accepted)))
            .await;
        let started = Payload::GameStarted(GameStarted {
            state: Some(state.clone()),
        });
        self.publish(RoutedEvent::to(
            &[&challenger.id, &user.id],
            convert::event(started),
        ))
        .await;

        Ok(Response::new(AcceptChallengeResponse {
            state: Some(state),
        }))
    }

    async fn reject_challenge(
        &self,
        request: Request<RejectChallengeRequest>,
    ) -> Result<Response<RejectChallengeResponse>, Status> {
        let request = request.into_inner();
        let user = authenticate(&request.token).await?;
        let payload = Payload::ChallengeRejected(ChallengeRejected {
            challenge_id: request.challenge_id,
            opponent: Some(convert::player(&user.id, &user.display_name)),
        });
        self.publish(RoutedEvent::to(
            &[&request.challenger_id],
            convert::event(payload),
        ))
        .await;
        Ok(Response::new(RejectChallengeResponse { success: true }))
    }

    async fn choose_mnstr(
        &self,
        request: Request<ChooseMnstrRequest>,
    ) -> Result<Response<ChooseMnstrResponse>, Status> {
        let request = request.into_inner();
        let user = authenticate(&request.token).await?;
        let mut battle = player_battle(&request.battle_id, &user.id).await?;
        require_active(&battle)?;
        if convert::phase_of(&battle) != BattlePhase::ChoosingMnstrs {
            return Err(Status::failed_precondition("Mnstrs are already chosen"));
        }

        let mut mnstr = find_mnstr(&request.mnstr_id).await?;
        if mnstr.user_id != user.id {
            return Err(Status::permission_denied("That mnstr is not yours"));
        }
        if mnstr.current_health <= 0 {
            return Err(Status::failed_precondition("That mnstr has no health left"));
        }
        mnstr.current_attack = mnstr.max_attack;
        mnstr.current_defense = mnstr.max_defense;
        if let Some(error) = mnstr.update().await {
            return Err(internal("Error updating mnstr", error));
        }

        if battle.challenger_id == user.id {
            battle.challenger_mnstr_id = Some(mnstr.id.clone());
        } else {
            battle.opponent_mnstr_id = Some(mnstr.id.clone());
        }
        if let Some(error) = battle.update().await {
            return Err(internal("Error updating battle", error));
        }

        if convert::phase_of(&battle) == BattlePhase::InProgress {
            let challenger_first = rand::rng().random_range(0..2) == 0;
            let first = turns::first_turn(&battle, challenger_first);
            self.broker
                .set_turn(&battle.id, &first)
                .await
                .map_err(|e| internal("Error saving turn", e))?;
        }

        let state = self.battle_state(&battle, false).await?;
        let payload = Payload::MnstrChosen(MnstrChosen {
            state: Some(state.clone()),
            user_id: user.id.clone(),
        });
        self.publish(RoutedEvent::to(
            &[&battle.challenger_id, &battle.opponent_id],
            convert::event(payload),
        ))
        .await;
        Ok(Response::new(ChooseMnstrResponse { state: Some(state) }))
    }

    async fn attack(
        &self,
        request: Request<TurnRequest>,
    ) -> Result<Response<TurnResponse>, Status> {
        self.take_turn(request.into_inner(), BattleTurnAction::Attack)
            .await
            .map(Response::new)
    }

    async fn defend(
        &self,
        request: Request<TurnRequest>,
    ) -> Result<Response<TurnResponse>, Status> {
        self.take_turn(request.into_inner(), BattleTurnAction::Defend)
            .await
            .map(Response::new)
    }

    async fn magic(&self, request: Request<TurnRequest>) -> Result<Response<TurnResponse>, Status> {
        self.take_turn(request.into_inner(), BattleTurnAction::Magic)
            .await
            .map(Response::new)
    }

    async fn escape(
        &self,
        request: Request<EscapeRequest>,
    ) -> Result<Response<EscapeResponse>, Status> {
        let request = request.into_inner();
        let user = authenticate(&request.token).await?;
        let mut battle = player_battle(&request.battle_id, &user.id).await?;
        require_active(&battle)?;
        let winner_id = turns::other_player(&battle, &user.id);
        let game_ended = self.end_game(&mut battle, &winner_id, true).await?;
        Ok(Response::new(EscapeResponse {
            game_ended: Some(game_ended),
        }))
    }

    async fn rejoin(
        &self,
        request: Request<RejoinRequest>,
    ) -> Result<Response<RejoinResponse>, Status> {
        let request = request.into_inner();
        let user = authenticate(&request.token).await?;
        let battle = player_battle(&request.battle_id, &user.id).await?;
        if let Err(status) = require_active(&battle) {
            let payload = Payload::Error(BattleError {
                message: status.message().to_string(),
                battle_id: Some(battle.id.clone()),
            });
            self.publish(RoutedEvent::to(&[&user.id], convert::event(payload)))
                .await;
            return Err(status);
        }

        let opponent = find_user(&turns::other_player(&battle, &user.id)).await?;
        let statuses = set_status(
            &user,
            BattleStatusState::InBattle,
            Some(&opponent),
            Some(&battle.id),
        )
        .await?;
        self.publish_status_changes(&statuses).await;

        let choosing = convert::phase_of(&battle) == BattlePhase::ChoosingMnstrs;
        let state = self.battle_state(&battle, choosing).await?;
        let payload = Payload::Rejoined(Rejoined {
            state: Some(state.clone()),
            user_id: user.id.clone(),
        });
        self.publish(RoutedEvent::to(
            &[&battle.challenger_id, &battle.opponent_id],
            convert::event(payload),
        ))
        .await;
        Ok(Response::new(RejoinResponse { state: Some(state) }))
    }
}
