//! Event routing and short-lived battle state for the gRPC battle service.
//!
//! Every server instance publishes battle events to one Redis channel and every
//! open `Join` stream subscribes to it, so players connected to different
//! instances still see each other. Each published event carries the user ids it
//! is meant for; an empty list means everyone in the lobby.

#[cfg(test)]
use std::{collections::HashMap, sync::Mutex};
use std::{pin::Pin, sync::Arc};

use anyhow::Error;
use futures::{Stream, StreamExt};
use prost::Message;
use redis::AsyncTypedCommands;
#[cfg(test)]
use tokio::sync::broadcast;
use tokio::sync::mpsc;
use tonic::Status;

use crate::proto::BattleEvent;

/// Redis pub/sub channel that carries encoded [`RoutedEvent`]s.
pub const BATTLE_EVENTS_CHANNEL: &str = "battle_events";

/// How long the current turn of a battle is remembered (24 hours).
const TURN_TTL_SECONDS: u64 = 60 * 60 * 24;

/// A battle event and the players it is meant for.
#[derive(Clone, PartialEq, Message)]
pub struct RoutedEvent {
    /// User ids that should receive the event. Empty means every player.
    #[prost(string, repeated, tag = "1")]
    pub recipients: Vec<String>,
    #[prost(message, optional, tag = "2")]
    pub event: Option<BattleEvent>,
}

impl RoutedEvent {
    /// An event for every player in the lobby.
    pub fn broadcast(event: BattleEvent) -> Self {
        Self {
            recipients: Vec::new(),
            event: Some(event),
        }
    }

    /// An event for the given players only.
    pub fn to(recipients: &[&str], event: BattleEvent) -> Self {
        Self {
            recipients: recipients.iter().map(|id| id.to_string()).collect(),
            event: Some(event),
        }
    }

    /// Whether `user_id` should receive this event.
    pub fn is_for(&self, user_id: &str) -> bool {
        self.recipients.is_empty() || self.recipients.iter().any(|id| id == user_id)
    }
}

pub type EventStream = Pin<Box<dyn Stream<Item = RoutedEvent> + Send>>;

/// Publishes and receives battle events, and remembers whose turn it is.
// `async_trait` adds `#[must_use]` to methods that already return a `Result`.
#[allow(clippy::double_must_use)]
#[tonic::async_trait]
pub trait BattleBroker: Send + Sync + 'static {
    async fn publish(&self, event: RoutedEvent) -> Result<(), Error>;
    async fn subscribe(&self) -> Result<EventStream, Error>;
    async fn turn(&self, battle_id: &str) -> Result<Option<String>, Error>;
    async fn set_turn(&self, battle_id: &str, user_id: &str) -> Result<(), Error>;
    async fn clear_turn(&self, battle_id: &str) -> Result<(), Error>;
}

fn turn_key(battle_id: &str) -> String {
    format!("battle_turn:{battle_id}")
}

/// The production broker, backed by Redis pub/sub and keys.
pub struct RedisBroker {
    client: redis::Client,
}

impl RedisBroker {
    pub fn new(client: redis::Client) -> Self {
        Self { client }
    }

    pub fn from_url(url: &str) -> Result<Self, Error> {
        Ok(Self::new(redis::Client::open(url)?))
    }

    async fn connection(&self) -> Result<redis::aio::MultiplexedConnection, Error> {
        Ok(self.client.get_multiplexed_async_connection().await?)
    }
}

#[tonic::async_trait]
impl BattleBroker for RedisBroker {
    async fn publish(&self, event: RoutedEvent) -> Result<(), Error> {
        let mut connection = self.connection().await?;
        connection
            .publish(BATTLE_EVENTS_CHANNEL, event.encode_to_vec())
            .await?;
        Ok(())
    }

    async fn subscribe(&self) -> Result<EventStream, Error> {
        let mut pubsub = self.client.get_async_pubsub().await?;
        pubsub.subscribe(BATTLE_EVENTS_CHANNEL).await?;
        let stream = pubsub.into_on_message().filter_map(|message| async move {
            let payload: Vec<u8> = message.get_payload().ok()?;
            RoutedEvent::decode(payload.as_slice()).ok()
        });
        Ok(Box::pin(stream))
    }

    async fn turn(&self, battle_id: &str) -> Result<Option<String>, Error> {
        let mut connection = self.connection().await?;
        Ok(connection.get(turn_key(battle_id)).await?)
    }

    async fn set_turn(&self, battle_id: &str, user_id: &str) -> Result<(), Error> {
        let mut connection = self.connection().await?;
        connection
            .set_ex(turn_key(battle_id), user_id, TURN_TTL_SECONDS)
            .await?;
        Ok(())
    }

    async fn clear_turn(&self, battle_id: &str) -> Result<(), Error> {
        let mut connection = self.connection().await?;
        connection.del(turn_key(battle_id)).await?;
        Ok(())
    }
}

/// An in-process broker for tests.
#[cfg(test)]
pub struct MemoryBroker {
    sender: broadcast::Sender<RoutedEvent>,
    turns: Mutex<HashMap<String, String>>,
}

#[cfg(test)]
impl Default for MemoryBroker {
    fn default() -> Self {
        let (sender, _) = broadcast::channel(256);
        Self {
            sender,
            turns: Mutex::new(HashMap::new()),
        }
    }
}

#[cfg(test)]
#[tonic::async_trait]
impl BattleBroker for MemoryBroker {
    async fn publish(&self, event: RoutedEvent) -> Result<(), Error> {
        // Nobody listening is not an error.
        let _ = self.sender.send(event);
        Ok(())
    }

    async fn subscribe(&self) -> Result<EventStream, Error> {
        let receiver = self.sender.subscribe();
        let stream = futures::stream::unfold(receiver, |mut receiver| async move {
            loop {
                match receiver.recv().await {
                    Ok(event) => return Some((event, receiver)),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        });
        Ok(Box::pin(stream))
    }

    async fn turn(&self, battle_id: &str) -> Result<Option<String>, Error> {
        Ok(self.turns.lock().unwrap().get(battle_id).cloned())
    }

    async fn set_turn(&self, battle_id: &str, user_id: &str) -> Result<(), Error> {
        self.turns
            .lock()
            .unwrap()
            .insert(battle_id.to_string(), user_id.to_string());
        Ok(())
    }

    async fn clear_turn(&self, battle_id: &str) -> Result<(), Error> {
        self.turns.lock().unwrap().remove(battle_id);
        Ok(())
    }
}

pub type SharedBroker = Arc<dyn BattleBroker>;

/// Forwards the events meant for `user_id` from `events` to `sender`.
///
/// Returns when the client goes away (`sender` closes) or when `events`
/// ends; in the second case the client is told with an `unavailable` error.
pub async fn forward_events(
    user_id: &str,
    mut events: EventStream,
    sender: mpsc::Sender<Result<BattleEvent, Status>>,
) {
    loop {
        tokio::select! {
            _ = sender.closed() => return,
            routed = events.next() => match routed {
                Some(routed) => {
                    if !routed.is_for(user_id) {
                        continue;
                    }
                    if let Some(event) = routed.event
                        && sender.send(Ok(event)).await.is_err()
                    {
                        return;
                    }
                }
                None => {
                    let _ = sender
                        .send(Err(Status::unavailable("Battle events stopped")))
                        .await;
                    return;
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{BattleError, battle_event::Payload};

    fn error_event(message: &str) -> BattleEvent {
        BattleEvent {
            id: "event".to_string(),
            payload: Some(Payload::Error(BattleError {
                message: message.to_string(),
                battle_id: None,
            })),
        }
    }

    #[test]
    fn broadcast_reaches_everyone() {
        let routed = RoutedEvent::broadcast(error_event("hi"));
        assert!(routed.is_for("a"));
        assert!(routed.is_for("b"));
    }

    #[test]
    fn targeted_event_reaches_only_recipients() {
        let routed = RoutedEvent::to(&["a", "b"], error_event("hi"));
        assert!(routed.is_for("a"));
        assert!(routed.is_for("b"));
        assert!(!routed.is_for("c"));
    }

    #[test]
    fn routed_event_round_trips_through_bytes() {
        let routed = RoutedEvent::to(&["a"], error_event("boom"));
        let decoded = RoutedEvent::decode(routed.encode_to_vec().as_slice()).unwrap();
        assert_eq!(decoded, routed);
    }

    #[tokio::test]
    async fn memory_broker_delivers_to_subscribers() {
        let broker = MemoryBroker::default();
        let mut stream = broker.subscribe().await.unwrap();
        broker
            .publish(RoutedEvent::to(&["a"], error_event("one")))
            .await
            .unwrap();
        let received = stream.next().await.unwrap();
        assert!(received.is_for("a"));
        assert!(!received.is_for("b"));
    }

    #[tokio::test]
    async fn memory_broker_tracks_turns() {
        let broker = MemoryBroker::default();
        assert_eq!(broker.turn("battle").await.unwrap(), None);
        broker.set_turn("battle", "a").await.unwrap();
        assert_eq!(broker.turn("battle").await.unwrap().as_deref(), Some("a"));
        broker.clear_turn("battle").await.unwrap();
        assert_eq!(broker.turn("battle").await.unwrap(), None);
    }

    #[tokio::test]
    async fn forward_events_routes_only_events_for_the_player() {
        let broker = MemoryBroker::default();
        let events = broker.subscribe().await.unwrap();
        let (sender, mut receiver) = mpsc::channel(8);
        let task = tokio::spawn(async move { forward_events("a", events, sender).await });

        for routed in [
            RoutedEvent::to(&["b"], error_event("for b")),
            RoutedEvent::to(&["a", "b"], error_event("for a and b")),
            RoutedEvent::broadcast(error_event("for everyone")),
            RoutedEvent {
                recipients: vec!["a".to_string()],
                event: None,
            },
            RoutedEvent::to(&["a"], error_event("for a")),
        ] {
            broker.publish(routed).await.unwrap();
        }

        let mut messages = Vec::new();
        for _ in 0..3 {
            let event = receiver.recv().await.unwrap().unwrap();
            match event.payload {
                Some(Payload::Error(error)) => messages.push(error.message),
                other => panic!("unexpected payload {other:?}"),
            }
        }
        assert_eq!(messages, vec!["for a and b", "for everyone", "for a"]);

        drop(receiver);
        broker
            .publish(RoutedEvent::broadcast(error_event("after close")))
            .await
            .unwrap();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn forward_events_reports_when_events_stop() {
        let events: EventStream = Box::pin(futures::stream::empty());
        let (sender, mut receiver) = mpsc::channel(1);
        forward_events("a", events, sender).await;
        let status = receiver.recv().await.unwrap().unwrap_err();
        assert_eq!(status.code(), tonic::Code::Unavailable);
        assert!(receiver.recv().await.is_none());
    }
}
