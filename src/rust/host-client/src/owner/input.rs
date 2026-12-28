//! Owner-thread FIFO input gesture scheduler sharing pointer position and
//! pressed button state across selector and coordinate operations.
use super::{
    Error, Message, Operation, OperationId, Owner, Session, Shared, State, Watch,
    execution::execute,
};
use crate::{engine::TaskError, operation::Slot};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

const POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

impl MouseButton {
    fn code(self) -> i16 {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
        }
    }
    fn mask(self) -> u16 {
        match self {
            Self::Left => 1,
            Self::Middle => 4,
            Self::Right => 2,
        }
    }
}

#[derive(Debug, Clone)]
pub enum InputSpec {
    Hover {
        selector: String,
        force: bool,
    },
    ClickSelector {
        selector: String,
        button: MouseButton,
        click_count: u32,
        delay: Duration,
        force: bool,
    },
    MouseMove {
        x: f64,
        y: f64,
        steps: u32,
    },
    MouseDown {
        button: MouseButton,
        click_count: u32,
    },
    MouseUp {
        button: MouseButton,
        click_count: u32,
    },
    MouseClick {
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: u32,
        delay: Duration,
    },
}

#[derive(Debug, Clone)]
enum GesturePhase {
    HoverResolve {
        selector: String,
        force: bool,
    },
    HoverMove {
        x: f64,
        y: f64,
        token: u64,
        force: bool,
    },
    ClickResolve {
        selector: String,
        button: MouseButton,
        click_count: u32,
        delay: Duration,
        force: bool,
        next_click: u32,
    },
    ClickMove {
        selector: String,
        x: f64,
        y: f64,
        token: u64,
        button: MouseButton,
        click_count: u32,
        delay: Duration,
        force: bool,
        next_click: u32,
    },
    ClickDown {
        selector: String,
        x: f64,
        y: f64,
        token: u64,
        button: MouseButton,
        click_count: u32,
        delay: Duration,
        force: bool,
        next_click: u32,
    },
    ClickUp {
        selector: String,
        x: f64,
        y: f64,
        token: u64,
        button: MouseButton,
        click_count: u32,
        delay: Duration,
        force: bool,
        next_click: u32,
    },
    MouseMove {
        x: f64,
        y: f64,
        start_x: f64,
        start_y: f64,
        step: u32,
        steps: u32,
        initialized: bool,
    },
    MouseDown {
        button: MouseButton,
        click_count: u32,
    },
    MouseUp {
        button: MouseButton,
        click_count: u32,
    },
    MouseClickMove {
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: u32,
        delay: Duration,
        next_click: u32,
    },
    MouseClickDown {
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: u32,
        delay: Duration,
        next_click: u32,
    },
    MouseClickUp {
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: u32,
        delay: Duration,
        next_click: u32,
    },
}

impl From<InputSpec> for GesturePhase {
    fn from(spec: InputSpec) -> Self {
        match spec {
            InputSpec::Hover { selector, force } => Self::HoverResolve { selector, force },
            InputSpec::ClickSelector {
                selector,
                button,
                click_count,
                delay,
                force,
            } => Self::ClickResolve {
                selector,
                button,
                click_count,
                delay,
                force,
                next_click: 1,
            },
            InputSpec::MouseMove { x, y, steps } => Self::MouseMove {
                x,
                y,
                start_x: 0.0,
                start_y: 0.0,
                step: 1,
                steps,
                initialized: false,
            },
            InputSpec::MouseDown {
                button,
                click_count,
            } => Self::MouseDown {
                button,
                click_count,
            },
            InputSpec::MouseUp {
                button,
                click_count,
            } => Self::MouseUp {
                button,
                click_count,
            },
            InputSpec::MouseClick {
                x,
                y,
                button,
                click_count,
                delay,
            } => Self::MouseClickMove {
                x,
                y,
                button,
                click_count,
                delay,
                next_click: 1,
            },
        }
    }
}

pub(super) struct Gesture {
    pub id: OperationId,
    deadline: Instant,
    pub slot: Arc<Slot<()>>,
    _watch: Option<Watch>,
    phase: GesturePhase,
    wake_at: Option<Instant>,
    held_button: Option<MouseButton>,
}

#[derive(Default)]
pub(super) struct InputState {
    x: f64,
    y: f64,
    buttons: u16,
    queue: VecDeque<Gesture>,
}

impl InputState {
    pub(super) fn has_pending(&self) -> bool {
        !self.queue.is_empty()
    }

    pub(super) fn next_wait(&self) -> Option<Duration> {
        let front = self.queue.front()?;
        Some(front.wake_at.map_or(Duration::ZERO, |at| {
            at.saturating_duration_since(Instant::now())
        }))
    }

    pub(super) fn remove(&mut self, id: OperationId) -> Option<Gesture> {
        let idx = self.queue.iter().position(|g| g.id == id)?;
        let gesture = self.queue.remove(idx)?;
        if let Some(btn) = gesture.held_button {
            self.buttons &= !btn.mask();
        }
        Some(gesture)
    }

    pub(super) fn retire_all(&mut self) -> Vec<Gesture> {
        self.buttons = 0;
        self.queue.drain(..).collect()
    }
}

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum EngineCommand<'a> {
    Position {
        selector: &'a str,
        force: bool,
    },
    Move {
        x: f64,
        y: f64,
        buttons: u16,
        modifiers: u8,
        expected_token: Option<u64>,
        force: bool,
    },
    Down {
        x: f64,
        y: f64,
        button: i16,
        buttons: u16,
        click_count: i32,
        modifiers: u8,
        expected_token: Option<u64>,
        force: bool,
    },
    Up {
        x: f64,
        y: f64,
        button: i16,
        buttons: u16,
        click_count: i32,
        modifiers: u8,
        expected_token: Option<u64>,
        force: bool,
    },
}

#[derive(Deserialize)]
struct EngineReply {
    status: String,
    x: Option<f64>,
    y: Option<f64>,
    token: Option<u64>,
    reason: Option<String>,
}

enum StepPlan {
    Send {
        cmd: String,
        pos_update: Option<(f64, f64)>,
        pressed: Option<MouseButton>,
        released: Option<MouseButton>,
    },
}

fn build_step(
    input: &mut InputState,
    phase: &mut GesturePhase,
    held: &mut Option<MouseButton>,
) -> StepPlan {
    match phase {
        GesturePhase::HoverResolve { selector, force }
        | GesturePhase::ClickResolve {
            selector, force, ..
        } => StepPlan::Send {
            cmd: serde_json::to_string(&EngineCommand::Position {
                selector,
                force: *force,
            })
            .expect("position JSON"),
            pos_update: None,
            pressed: None,
            released: None,
        },
        GesturePhase::HoverMove {
            x, y, token, force, ..
        }
        | GesturePhase::ClickMove {
            x, y, token, force, ..
        } => StepPlan::Send {
            cmd: serde_json::to_string(&EngineCommand::Move {
                x: *x,
                y: *y,
                buttons: input.buttons,
                modifiers: 0,
                expected_token: Some(*token),
                force: *force,
            })
            .expect("move JSON"),
            pos_update: Some((*x, *y)),
            pressed: None,
            released: None,
        },
        GesturePhase::ClickDown {
            x,
            y,
            token,
            button,
            force,
            next_click,
            ..
        } => {
            let next_buttons = input.buttons | button.mask();
            input.buttons = next_buttons;
            *held = Some(*button);
            StepPlan::Send {
                cmd: serde_json::to_string(&EngineCommand::Down {
                    x: *x,
                    y: *y,
                    button: button.code(),
                    buttons: next_buttons,
                    click_count: *next_click as i32,
                    modifiers: 0,
                    expected_token: Some(*token),
                    force: *force,
                })
                .expect("down JSON"),
                pos_update: Some((*x, *y)),
                pressed: Some(*button),
                released: None,
            }
        }
        GesturePhase::ClickUp {
            x,
            y,
            token,
            button,
            force,
            next_click,
            ..
        } => {
            let next_buttons = input.buttons & !button.mask();
            input.buttons = next_buttons;
            *held = None;
            StepPlan::Send {
                cmd: serde_json::to_string(&EngineCommand::Up {
                    x: *x,
                    y: *y,
                    button: button.code(),
                    buttons: next_buttons,
                    click_count: *next_click as i32,
                    modifiers: 0,
                    expected_token: Some(*token),
                    force: *force,
                })
                .expect("up JSON"),
                pos_update: Some((*x, *y)),
                pressed: None,
                released: Some(*button),
            }
        }
        GesturePhase::MouseMove {
            x,
            y,
            start_x,
            start_y,
            step,
            steps,
            initialized,
        } => {
            if !*initialized {
                *start_x = input.x;
                *start_y = input.y;
                *initialized = true;
            }
            let (tx, ty) = if *step >= *steps {
                (*x, *y)
            } else {
                let ratio = f64::from(*step) / f64::from(*steps);
                (
                    *start_x + (*x - *start_x) * ratio,
                    *start_y + (*y - *start_y) * ratio,
                )
            };
            StepPlan::Send {
                cmd: serde_json::to_string(&EngineCommand::Move {
                    x: tx,
                    y: ty,
                    buttons: input.buttons,
                    modifiers: 0,
                    expected_token: None,
                    force: false,
                })
                .expect("mouse move JSON"),
                pos_update: Some((tx, ty)),
                pressed: None,
                released: None,
            }
        }
        GesturePhase::MouseDown {
            button,
            click_count,
        } => {
            let next_buttons = input.buttons | button.mask();
            input.buttons = next_buttons;
            *held = Some(*button);
            StepPlan::Send {
                cmd: serde_json::to_string(&EngineCommand::Down {
                    x: input.x,
                    y: input.y,
                    button: button.code(),
                    buttons: next_buttons,
                    click_count: *click_count as i32,
                    modifiers: 0,
                    expected_token: None,
                    force: false,
                })
                .expect("mouse down JSON"),
                pos_update: None,
                pressed: Some(*button),
                released: None,
            }
        }
        GesturePhase::MouseUp {
            button,
            click_count,
        } => {
            let next_buttons = input.buttons & !button.mask();
            input.buttons = next_buttons;
            *held = None;
            StepPlan::Send {
                cmd: serde_json::to_string(&EngineCommand::Up {
                    x: input.x,
                    y: input.y,
                    button: button.code(),
                    buttons: next_buttons,
                    click_count: *click_count as i32,
                    modifiers: 0,
                    expected_token: None,
                    force: false,
                })
                .expect("mouse up JSON"),
                pos_update: None,
                pressed: None,
                released: Some(*button),
            }
        }
        GesturePhase::MouseClickMove { x, y, .. } => StepPlan::Send {
            cmd: serde_json::to_string(&EngineCommand::Move {
                x: *x,
                y: *y,
                buttons: input.buttons,
                modifiers: 0,
                expected_token: None,
                force: false,
            })
            .expect("mouse click move JSON"),
            pos_update: Some((*x, *y)),
            pressed: None,
            released: None,
        },
        GesturePhase::MouseClickDown {
            x,
            y,
            button,
            next_click,
            ..
        } => {
            let next_buttons = input.buttons | button.mask();
            input.buttons = next_buttons;
            *held = Some(*button);
            StepPlan::Send {
                cmd: serde_json::to_string(&EngineCommand::Down {
                    x: *x,
                    y: *y,
                    button: button.code(),
                    buttons: next_buttons,
                    click_count: *next_click as i32,
                    modifiers: 0,
                    expected_token: None,
                    force: false,
                })
                .expect("mouse click down JSON"),
                pos_update: Some((*x, *y)),
                pressed: Some(*button),
                released: None,
            }
        }
        GesturePhase::MouseClickUp {
            x,
            y,
            button,
            next_click,
            ..
        } => {
            let next_buttons = input.buttons & !button.mask();
            input.buttons = next_buttons;
            *held = None;
            StepPlan::Send {
                cmd: serde_json::to_string(&EngineCommand::Up {
                    x: *x,
                    y: *y,
                    button: button.code(),
                    buttons: next_buttons,
                    click_count: *next_click as i32,
                    modifiers: 0,
                    expected_token: None,
                    force: false,
                })
                .expect("mouse click up JSON"),
                pos_update: Some((*x, *y)),
                pressed: None,
                released: Some(*button),
            }
        }
    }
}

pub(super) fn advance(session: &Session, shared: &Shared) -> bool {
    loop {
        let mut state = shared.lock().unwrap();
        if state.pending.is_none() {
            return false;
        }
        let now = Instant::now();
        let (id, deadline, mut phase, mut held) = {
            let Some(front) = state.input.queue.front_mut() else {
                return true;
            };
            let id = front.id;
            let deadline = front.deadline;
            if now >= deadline {
                let gesture = state.input.remove(id);
                state.forget_ticket(id);
                drop(state);
                if let Some(g) = gesture {
                    g.slot.complete(Err(Error::Timeout));
                }
                continue;
            }
            if front.wake_at.is_some_and(|at| at > now) {
                return true;
            }
            front.wake_at = None;
            (id, deadline, front.phase.clone(), front.held_button)
        };
        let StepPlan::Send {
            cmd,
            pos_update,
            pressed,
            released,
        } = build_step(&mut state.input, &mut phase, &mut held);
        if let Some(front) = state.input.queue.front_mut() {
            front.held_button = held;
            front.phase = phase.clone();
        }
        let (outcome, mut state) = execute(shared, state, session, id, || session.input(&cmd));
        let closed = state.pending.is_none();
        let Ok(result) = outcome else {
            drop(state);
            State::stop(shared);
            return false;
        };
        if closed {
            return false;
        }
        if state.input.queue.front().is_none_or(|g| g.id != id) {
            continue;
        }
        let now = Instant::now();
        let finish_gesture = match result {
            Err(TaskError::Terminated) => {
                let err = if now >= deadline {
                    Error::Timeout
                } else {
                    Error::Failed("JavaScript execution was terminated".into())
                };
                Some(Err(err))
            }
            Err(TaskError::Failed(msg)) => Some(Err(Error::Failed(msg))),
            Ok(raw) => match serde_json::from_str::<EngineReply>(&raw) {
                Err(e) => Some(Err(Error::Failed(format!("Invalid input reply: {e}")))),
                Ok(reply) => {
                    if reply.status == "ok"
                        && let Some((px, py)) = pos_update
                    {
                        state.input.x = px;
                        state.input.y = py;
                    }
                    if reply.status != "ok"
                        && let Some(btn) = pressed
                    {
                        state.input.buttons &= !btn.mask();
                        if let Some(g) = state.input.queue.front_mut() {
                            g.held_button = None;
                        }
                    }
                    let _ = released;
                    apply_reply(state.input.queue.front_mut().unwrap(), reply, now, deadline)
                }
            },
        };
        if let Some(res) = finish_gesture {
            let gesture = state.input.remove(id);
            state.forget_ticket(id);
            drop(state);
            if let Some(g) = gesture {
                g.slot.complete(res);
            }
            continue;
        }
        if state
            .input
            .queue
            .front()
            .is_some_and(|g| g.wake_at.is_some_and(|at| at > now))
        {
            return true;
        }
    }
}

fn apply_reply(
    gesture: &mut Gesture,
    reply: EngineReply,
    now: Instant,
    deadline: Instant,
) -> Option<Result<(), Error>> {
    let poll_next = || (now + POLL_INTERVAL).min(deadline);
    match reply.status.as_str() {
        "aborted" => {
            return Some(Err(Error::Failed(
                reply
                    .reason
                    .unwrap_or_else(|| "Input gesture aborted".into()),
            )));
        }
        "missing" | "hidden" | "obscured" => match &gesture.phase {
            GesturePhase::HoverResolve { .. } | GesturePhase::ClickResolve { .. } => {
                gesture.wake_at = Some(poll_next());
                return None;
            }
            GesturePhase::HoverMove { force, .. } => {
                let GesturePhase::HoverMove { .. } = &gesture.phase else {
                    unreachable!()
                };
                if *force {
                    return Some(Err(Error::Failed(
                        reply
                            .reason
                            .unwrap_or_else(|| "Hover target obscured".into()),
                    )));
                }
                gesture.wake_at = Some(poll_next());
                return None;
            }
            GesturePhase::ClickMove {
                selector,
                button,
                click_count,
                delay,
                force,
                next_click,
                ..
            }
            | GesturePhase::ClickDown {
                selector,
                button,
                click_count,
                delay,
                force,
                next_click,
                ..
            } => {
                gesture.phase = GesturePhase::ClickResolve {
                    selector: selector.clone(),
                    button: *button,
                    click_count: *click_count,
                    delay: *delay,
                    force: *force,
                    next_click: *next_click,
                };
                gesture.wake_at = Some(poll_next());
                return None;
            }
            _ => {
                return Some(Err(Error::Failed(
                    reply
                        .reason
                        .unwrap_or_else(|| "Input target unavailable".into()),
                )));
            }
        },
        "ok" => {}
        other => {
            return Some(Err(Error::Failed(format!(
                "Unexpected input reply status: {other}"
            ))));
        }
    }

    match gesture.phase.clone() {
        GesturePhase::HoverResolve { selector, force } => {
            let (Some(x), Some(y), Some(token)) = (reply.x, reply.y, reply.token) else {
                return Some(Err(Error::Failed(format!(
                    "Missing geometry for selector '{selector}'"
                ))));
            };
            gesture.phase = GesturePhase::HoverMove { x, y, token, force };
            None
        }
        GesturePhase::HoverMove { .. } => Some(Ok(())),
        GesturePhase::ClickResolve {
            selector,
            button,
            click_count,
            delay,
            force,
            next_click,
        } => {
            let (Some(x), Some(y), Some(token)) = (reply.x, reply.y, reply.token) else {
                return Some(Err(Error::Failed(format!(
                    "Missing geometry for selector '{selector}'"
                ))));
            };
            gesture.phase = GesturePhase::ClickMove {
                selector,
                x,
                y,
                token,
                button,
                click_count,
                delay,
                force,
                next_click,
            };
            None
        }
        GesturePhase::ClickMove {
            selector,
            x,
            y,
            token,
            button,
            click_count,
            delay,
            force,
            next_click,
        } => {
            gesture.phase = GesturePhase::ClickDown {
                selector,
                x,
                y,
                token,
                button,
                click_count,
                delay,
                force,
                next_click,
            };
            None
        }
        GesturePhase::ClickDown {
            selector,
            x,
            y,
            token,
            button,
            click_count,
            delay,
            force,
            next_click,
        } => {
            gesture.phase = GesturePhase::ClickUp {
                selector,
                x,
                y,
                token,
                button,
                click_count,
                delay,
                force,
                next_click,
            };
            if !delay.is_zero() {
                gesture.wake_at = Some((now + delay).min(deadline));
            }
            None
        }
        GesturePhase::ClickUp {
            selector,
            x,
            y,
            token,
            button,
            click_count,
            delay,
            force,
            next_click,
        } => {
            if next_click < click_count {
                gesture.phase = GesturePhase::ClickDown {
                    selector,
                    x,
                    y,
                    token,
                    button,
                    click_count,
                    delay,
                    force,
                    next_click: next_click + 1,
                };
                None
            } else {
                Some(Ok(()))
            }
        }
        GesturePhase::MouseMove {
            x,
            y,
            start_x,
            start_y,
            step,
            steps,
            initialized,
        } => {
            if step < steps {
                gesture.phase = GesturePhase::MouseMove {
                    x,
                    y,
                    start_x,
                    start_y,
                    step: step + 1,
                    steps,
                    initialized,
                };
                None
            } else {
                Some(Ok(()))
            }
        }
        GesturePhase::MouseDown { .. } | GesturePhase::MouseUp { .. } => Some(Ok(())),
        GesturePhase::MouseClickMove {
            x,
            y,
            button,
            click_count,
            delay,
            next_click,
        } => {
            gesture.phase = GesturePhase::MouseClickDown {
                x,
                y,
                button,
                click_count,
                delay,
                next_click,
            };
            None
        }
        GesturePhase::MouseClickDown {
            x,
            y,
            button,
            click_count,
            delay,
            next_click,
        } => {
            gesture.phase = GesturePhase::MouseClickUp {
                x,
                y,
                button,
                click_count,
                delay,
                next_click,
            };
            if !delay.is_zero() {
                gesture.wake_at = Some((now + delay).min(deadline));
            }
            None
        }
        GesturePhase::MouseClickUp {
            x,
            y,
            button,
            click_count,
            delay,
            next_click,
        } => {
            if next_click < click_count {
                gesture.phase = GesturePhase::MouseClickDown {
                    x,
                    y,
                    button,
                    click_count,
                    delay,
                    next_click: next_click + 1,
                };
                None
            } else {
                Some(Ok(()))
            }
        }
    }
}

impl Owner {
    pub fn input(&self, spec: InputSpec, deadline: Instant) -> Result<(), Error> {
        self.submit_input(spec, deadline)?.result_ref(None).copied()
    }

    pub fn submit_input(&self, spec: InputSpec, deadline: Instant) -> Result<Operation<()>, Error> {
        let mut state = self.state.lock().unwrap();
        let id = state.ticket()?;
        let watch = State::watch(&self.state, &self.clock, id, deadline, |shared, id| {
            State::abort(shared, id, Error::Timeout)
        })?;
        let slot = Slot::new();
        state.input.queue.push_back(Gesture {
            id,
            deadline,
            slot: slot.clone(),
            _watch: Some(watch),
            phase: spec.into(),
            wake_at: None,
            held_button: None,
        });
        let sent = state
            .pending
            .as_ref()
            .is_some_and(|send| send.send(Message::StartInput).is_ok());
        drop(state);
        if !sent {
            State::abort(&self.state, id, Error::Closed);
            return Err(Error::Closed);
        }
        Ok(Operation {
            id,
            state: Arc::downgrade(&self.state),
            slot,
        })
    }
}
