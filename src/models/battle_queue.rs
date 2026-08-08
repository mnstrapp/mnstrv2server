use serde::{Serialize, Deserialize};
use crate::models::{mnstr::Mnstr, user::User};

#[derive(Serialize, Deserialize)]
pub enum BattleQueueChannel {
    Lobby,
    Battle,
}

#[derive(Serialize, Deserialize)]
pub enum BattleQueueAction {
    Joined,
    Left,
    Ready,
    Unready,
    Requested,
    Accepted,
    Rejected,
    Cancelled,
    Watch,
    List,
    Challenge,
    Accept,
    Reject,
    GameStarted,
    GameEnded,
    MnstrChosen,
    InGameAction,
    Rejoin,
    Rejoined,
    Attack,
    Defend,
    Magic,
    Escape,
    SortMnstrs,
}

#[derive(Serialize, Deserialize)]
pub enum BattleQueueData {
    Null,
    Challenge(ChallengeData),
}

#[derive(Serialize, Deserialize)]
pub struct ChallengeData {
    challenger_id: String,
    opponent_id: String,
}

#[derive(Serialize, Deserialize)]
pub struct BattleQueue {
    user_id: String,
    user_mnstr_id: String,
    opponent_id: String,
    opponent_mnstr_id: String,
    channel: BattleQueueChannel,
    action: BattleQueueAction,
    data: BattleQueueData,
}

impl BattleQueue {
    pub fn new(user: User, mnstr: Mnstr, opponent: User, opponent_mnstr: Mnstr, channel: BattleQueueChannel, action: BattleQueueAction, data: BattleQueueData) -> Self {
        Self {
            user_id: user.id,
            user_mnstr_id: mnstr.id,
            opponent_id: opponent.id,
            opponent_mnstr_id: opponent_mnstr.id,
            channel: channel,
            action: action,
            data: data,
        }
    }
}
