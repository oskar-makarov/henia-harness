//! `ask_owner` in a session: the question is stored and shown, the turn waits for the
//! answer or goes on, and a late answer arrives as a message of the owner.

use std::sync::Arc;

use henia_protocol::{
    Delivery, Event, MessageOrigin, OwnerQuestion, SessionKind, SessionState, ToolCall, ToolResult,
};
use serde::Deserialize;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{parse_arguments, Session, STOPPED};
use crate::questions::{self, MAX_ANSWER, MAX_OPTION, MAX_OPTIONS, MAX_QUESTION};
use crate::{lock, new_id, now_ms};

pub(super) const NAME: &str = questions::NAME;

#[derive(Deserialize)]
struct Args {
    question: String,
    #[serde(default)]
    options: Vec<String>,
    wait: Option<bool>,
}

fn cut(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

impl Session {
    pub(super) async fn run_ask_owner(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        let result = |text: &str, is_error: bool| {
            (
                ToolResult::Text {
                    text: text.to_string(),
                },
                is_error,
            )
        };
        if self.info().kind == SessionKind::Subagent {
            return result(
                "A subagent cannot ask the owner. Put the question in your report.",
                true,
            );
        }
        let args: Args = match parse_arguments(&call.arguments)
            .map_err(|e| e.to_string())
            .and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string()))
        {
            Ok(args) => args,
            Err(error) => return result(&format!("Invalid arguments: {error}"), true),
        };
        let scrubber = self.shared.vault.scrubber();
        let clean = |text: &str, max| cut(&scrubber.scrub(text), max);
        let question = OwnerQuestion {
            id: new_id(),
            call_id: call.id.clone(),
            question: clean(&args.question, MAX_QUESTION),
            options: args
                .options
                .iter()
                .map(|o| clean(o, MAX_OPTION))
                .filter(|o| !o.is_empty())
                .take(MAX_OPTIONS)
                .collect(),
            wait: args.wait.unwrap_or(true),
            draft: None,
            created_at: now_ms(),
        };
        if question.question.is_empty() {
            return result("Give the question.", true);
        }
        // Registered before the question is shown: an answer may come at once.
        let (answer, answered) = oneshot::channel();
        if question.wait {
            lock(&self.waiting_answers).insert(question.id.clone(), answer);
        }
        if let Err(error) = self.shared.store.add_question(&self.id, &question) {
            lock(&self.waiting_answers).remove(&question.id);
            return result(&error, true);
        }
        let (id, wait) = (question.id.clone(), question.wait);
        if wait {
            self.set_state(SessionState::WaitingForUser, None);
        }
        let asked = Event::QuestionAsked { question };
        crate::push::on_event(&self.shared, &self.info(), &asked);
        self.emit(asked);
        self.count_questions();
        if !wait {
            return result(
                "The question is recorded and the owner sees it. Do not wait: go on with what \
                 can be done without the answer. It will arrive later as a message quoting the \
                 question.",
                false,
            );
        }
        let answer = tokio::select! {
            biased;
            answer = answered => answer.ok(),
            _ = cancel.cancelled() => None,
        };
        lock(&self.waiting_answers).remove(&id);
        self.waiting_over();
        // The call ends without an answer (the agent gave up): the question stays, unwaited.
        if answer.is_none() {
            let _ = self.shared.store.questions_stop_waiting(Some(&id));
            self.show_question(&id);
        }
        match answer {
            Some(Some(answer)) => result(&format!("The owner answered: {answer}"), false),
            Some(None) => result(
                "The owner skipped this question. Decide yourself and say what you chose.",
                false,
            ),
            None if cancel.is_cancelled() => result(STOPPED, true),
            None => result(
                "No answer yet. The question stays open and the answer will arrive as a message.",
                false,
            ),
        }
    }

    /// Back to running once nothing in the turn waits for the owner.
    fn waiting_over(&self) {
        let waiting = !lock(&self.waiting_answers).is_empty();
        let over = {
            let data = lock(&self.data);
            !waiting
                && data.pending.is_none()
                && data.cancel.is_some()
                && data.info.state == SessionState::WaitingForUser
        };
        if over {
            self.set_state(SessionState::Running, None);
        }
    }

    /// Sends an open question to the screens again. The phones are not woken: that is
    /// only for a new one.
    fn show_question(&self, id: &str) {
        let open = self
            .shared
            .store
            .open_questions(&self.id)
            .unwrap_or_default();
        if let Some(question) = open.into_iter().find(|q| q.id == id) {
            self.emit(Event::QuestionAsked { question });
        }
    }

    fn count_questions(&self) {
        let open = self
            .shared
            .store
            .open_questions(&self.id)
            .map_or(0, |q| q.len() as u32);
        if self.info().open_questions != open {
            self.update_info(|info| info.open_questions = open);
        }
    }

    fn close_question(&self, question_id: &str) {
        self.emit(Event::QuestionClosed {
            question_id: question_id.to_string(),
        });
        self.count_questions();
    }

    /// The owner's answer (`None`: skipped). A turn that waits for it gets it as the
    /// tool's result, otherwise it goes to the session as a message.
    pub fn answer_question(
        self: &Arc<Self>,
        question_id: &str,
        answer: Option<String>,
    ) -> Result<(), String> {
        // Two screens answering at once must not send two messages.
        let _one_at_a_time = lock(&self.answering);
        let question = self
            .shared
            .store
            .open_questions(&self.id)?
            .into_iter()
            .find(|q| q.id == question_id)
            .ok_or("This question is already closed.")?;
        let answer = match answer {
            Some(answer) => Some(cut(&answer, MAX_ANSWER)).filter(|a| !a.is_empty()),
            None => None,
        };
        // Only while the turn that asked is still there to read it.
        let waiter = lock(&self.waiting_answers)
            .remove(question_id)
            .filter(|_| self.is_busy());
        let Some(answer) = answer else {
            self.shared.store.delete_question(question_id)?;
            if let Some(waiter) = waiter {
                let _ = waiter.send(None);
            }
            self.close_question(question_id);
            return Ok(());
        };
        if let Some(waiter) = waiter {
            if waiter.send(Some(answer.clone())).is_ok() {
                self.shared.store.delete_question(question_id)?;
                self.close_question(question_id);
                return Ok(());
            }
        }
        let text = questions::answer_message(&question.question, &answer);
        match self.send_input(text, Delivery::Queue, Some(MessageOrigin::User))? {
            Some(queue_id) => {
                self.shared
                    .store
                    .question_queued(question_id, &answer, &queue_id)?;
                // The running turn may have taken it already.
                if !lock(&self.data)
                    .queue
                    .iter()
                    .any(|q| q.queue_id == queue_id)
                {
                    self.shared.store.question_delivered(&queue_id)?;
                }
            }
            None => self.shared.store.delete_question(question_id)?,
        }
        self.close_question(question_id);
        Ok(())
    }

    /// A queued answer that never reached the agent: its question is open again.
    pub(super) fn reopen_question(&self, queue_id: &str) {
        let Ok(Some(id)) = self.shared.store.question_dropped(queue_id) else {
            return;
        };
        self.show_question(&id);
        self.count_questions();
    }

    /// The user stopped the turn: the questions it waited for are taken back. A core that
    /// closes does not call this, so they are still there after the next start.
    pub fn withdraw_waiting_questions(&self) {
        let waiting: Vec<_> = lock(&self.waiting_answers).drain().collect();
        for (id, _) in &waiting {
            let _ = self.shared.store.delete_question(id);
            self.close_question(id);
        }
    }
}
