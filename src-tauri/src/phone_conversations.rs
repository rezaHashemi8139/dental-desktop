//! Which conversation the phone shows and has, and what it does with the colleague's others (mobile spec
//! FR-22, FR-29b, FR-29d, FR-32..FR-34). The colleague is always the session's, never one the phone names.
//! Everything here runs under the session's lock; what comes out of it is finished after (`Opening`).

use crate::assistant::{self, Event, Live};
use crate::assistant_history;
use crate::assistant_payment::PaymentCard;
use crate::assistant_run::Card;
use crate::auth::Session;
use crate::message::Message;
use crate::phone_bridge::Phone;
use crate::phone_cards::for_phone;
use crate::phone_channel::{Conversation, ConversationState};
use crate::phone_history;

/// A turn runs on the phone: nothing else is opened meanwhile.
const WAIT_FOR_TURN: &str = "mobile.chats.waitForTurn";
const DELETE_WHILE_RUNNING: &str = "assistant.errors.deleteWhileRunning";

/// A conversation that goes to the phone, and what is left to do without the session's lock.
pub struct Opening {
    pub conversation: Conversation,
    /// For `Phone::let_go`.
    pub let_go: Option<[u8; 16]>,
    /// A turn to cancel on the server.
    pub dropped: Option<[u8; 16]>,
}

/// Shows conversation `id` on the phone. It becomes the phone's own, unless a turn runs or a card waits in it
/// on this computer: then the phone only reads it, and gets it when that is over (FR-33, AC-88).
pub fn show(session: &Session, live: &mut Live, phone: &Phone, id: [u8; 16], now: i64) -> Result<Opening, Message> {
    let (db, user_id) = (&session.db, &session.info.user_id);
    if !assistant_history::owns(db, &id, user_id)? {
        return Err(assistant_history::not_found());
    }
    live.of(user_id, session.data_epoch());
    let own = phone.conversation() == Some(id);
    let busy = !own && live.is_busy(&id, now);
    // What waits on the other side is void when a conversation moves; so is a card that ran out.
    let moves = !own && !busy;
    let dropped = if moves || live.card_ran_out(&id, now) { live.void_buttons(db, &id, user_id, now)? } else { None };
    let state = match busy {
        true => ConversationState::Busy,
        false if live.is_over(&id, now) => ConversationState::Ended,
        false => ConversationState::Open,
    };
    let currency = live.currency;
    let live_part = live.live_part(&id, now).map(|(from, events)| {
        let events = events.into_iter().map(|event| if busy { without_buttons(event) } else { event });
        (from, events.map(|event| for_phone(event, currency)).collect())
    });
    let conversation = Conversation::newest(hex::encode(id), state, live_part, |before, max_bytes| {
        phone_history::part(db, &id, user_id, before, max_bytes)
    })?;
    Ok(Opening { conversation, let_go: phone.show(Some(id), !busy), dropped })
}

/// The desktop's own buttons do not go to the phone.
fn without_buttons(mut event: Event) -> Event {
    if let Event::Card { card, .. } = &mut event {
        match card {
            Card::Confirm { token, .. } => token.clear(),
            Card::Chooser { rows, none_token, .. } => {
                rows.iter_mut().for_each(|row| row.token.clear());
                none_token.clear();
            }
            Card::Done { undo_token, undo_until, .. } | Card::Payment(PaymentCard::Recorded { undo_token, undo_until, .. }) => {
                (*undo_token, *undo_until) = (None, None);
            }
            Card::Payment(PaymentCard::Confirm { token, .. }) => token.clear(),
            Card::Payment(PaymentCard::Amount { options, none_token, .. }) => {
                options.iter_mut().for_each(|option| option.token.clear());
                none_token.clear();
            }
            _ => {}
        }
    }
    event
}

/// What a phone starts with (`phone_bridge::Host::connected`): the conversation it had, also when it ended or was
/// deleted; after a login the colleague's latest one from a phone, if it still takes messages (FR-22).
pub fn on_connect(session: &Session, live: &mut Live, phone: &Phone, now: i64) -> Result<Option<Opening>, Message> {
    let (db, user_id) = (&session.db, &session.info.user_id);
    if let Some(id) = phone.shown() {
        return if assistant_history::owns(db, &id, user_id)? { show(session, live, phone, id, now).map(Some) } else { Ok(Some(gone(phone, id))) };
    }
    let latest = assistant_history::latest_phone_conversation(db, user_id, now - assistant::IDLE_LIMIT_MS)?;
    live.of(user_id, session.data_epoch());
    match latest.filter(|id| !live.is_over(id, now)) {
        Some(id) => show(session, live, phone, id, now).map(Some),
        None => Ok(None),
    }
}

/// The phone waits for the conversation it shows: it gets it once the desktop is done with it.
pub fn take_over(session: &Session, live: &mut Live, phone: &Phone, now: i64) -> Result<Option<Opening>, Message> {
    let Some(id) = phone.shown().filter(|_| phone.conversation().is_none()) else { return Ok(None) };
    if !assistant_history::owns(&session.db, &id, &session.info.user_id)? {
        return Ok(Some(gone(phone, id)));
    }
    live.of(&session.info.user_id, session.data_epoch());
    if live.is_busy(&id, now) {
        return Ok(None);
    }
    show(session, live, phone, id, now).map(Some)
}

/// Conversation `id`, which the phone showed, was deleted.
fn gone(phone: &Phone, id: [u8; 16]) -> Opening {
    let conversation = Conversation { state: ConversationState::Gone, ..Conversation::empty(hex::encode(id)) };
    Opening { conversation, let_go: phone.show(None, false), dropped: None }
}

/// The phone opens nothing else (`to`; none: a new one) while its turn runs (AC-89). A waiting card does not
/// hinder it: it is dropped. The conversation it has can always be read again.
pub fn may_leave(session: &Session, live: &mut Live, phone: &Phone, to: Option<[u8; 16]>) -> Result<(), Message> {
    live.of(&session.info.user_id, session.data_epoch());
    match phone.conversation() {
        Some(own) if to != Some(own) && live.turn_runs(&own) => Err(Message::new(WAIT_FOR_TURN)),
        _ => Ok(()),
    }
}

/// Deletes conversation `id` for the phone, at once and with a card that waits in it, but not while a turn runs in
/// it on either side (FR-34). Returns a turn to cancel on the server.
pub fn delete(session: &Session, live: &mut Live, id: [u8; 16]) -> Result<Option<[u8; 16]>, Message> {
    let (db, user_id) = (&session.db, &session.info.user_id);
    if !assistant_history::owns(db, &id, user_id)? {
        return Err(assistant_history::not_found());
    }
    let conversations = live.of(user_id, session.data_epoch());
    if conversations.get(&id).is_some_and(assistant::Conversation::turn_runs) {
        return Err(Message::new(DELETE_WHILE_RUNNING));
    }
    assistant_history::delete(db, &hex::encode(id), user_id)?;
    Ok(conversations.remove(&id).and_then(|conversation| conversation.open_turn()))
}
