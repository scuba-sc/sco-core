// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy)]
pub(super) struct Route {
    pub lease: Handle,
    pub publication: Handle,
    pub consumer: Handle,
}

#[derive(Clone, Copy)]
pub(super) enum Callout {
    Callback,
    FinalStopping,
    Provider(Route),
    Disposer,
}

#[derive(Clone)]
pub(super) struct Failure(pub Handle, pub ResultCode, pub String);

pub(super) struct Frame {
    pub kernel: Kernel,
    pub owner: Handle,
    callout: Callout,
    pub pinned: [Handle; 8],
    /// Bit i marks pinned[i] as newly created by this call; invalidate on failed return.
    pub created_mask: u8,
    pub detail: Option<String>,
    diagnostic: Option<Failure>,
}

thread_local! {
    static TURN: Cell<usize> = const { Cell::new(0) };
    static STACK: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    static OUTER: RefCell<Option<Failure>> = const { RefCell::new(None) };
}

pub(super) fn on_host(kernel: &Kernel) -> bool {
    TURN.get() == Arc::as_ptr(&kernel.0) as usize
}
pub(super) fn turn<T>(kernel: &Kernel, action: impl FnOnce() -> T) -> KResult<T> {
    if std::thread::current().id() != kernel.0.host {
        return Err(WRONG_CONTEXT);
    }
    if TURN.get() != 0 {
        return Err(BUSY);
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TURN.set(0);
        }
    }
    TURN.set(Arc::as_ptr(&kernel.0) as usize);
    let _reset = Reset;
    Ok(action())
}

pub(super) fn has_frame() -> bool {
    STACK.with_borrow(|s| !s.is_empty())
}
pub(super) fn caller_matches(owner: Handle) -> bool {
    STACK.with_borrow(|s| s.last().is_none_or(|f| f.owner == owner))
}
pub(super) fn provider_frame() -> bool {
    STACK.with_borrow(|s| {
        s.last()
            .is_some_and(|f| matches!(f.callout, Callout::Provider(_)))
    })
}
pub(super) fn disposing() -> bool {
    STACK.with_borrow(|s| {
        s.last()
            .is_some_and(|f| matches!(f.callout, Callout::Disposer))
    })
}
pub(super) fn in_stopping_notification(kernel: &Kernel, owner: Handle) -> bool {
    on_host(kernel)
        && STACK.with_borrow(|s| {
            s.last().is_some_and(|f| {
                matches!(f.callout, Callout::FinalStopping)
                    && f.owner == owner
                    && Arc::ptr_eq(&f.kernel.0, &kernel.0)
            })
        })
}
pub(super) fn route(owner: Handle) -> Option<Kernel> {
    STACK.with_borrow(|s| {
        s.last()
            .filter(|f| f.owner == owner)
            .map(|f| f.kernel.clone())
    })
}
pub(super) fn provider_route(provider: Handle, consumer: Handle) -> Option<Kernel> {
    STACK.with_borrow(|s| {
        let frame = s.last().filter(|f| f.owner == provider)?;
        let Callout::Provider(route) = frame.callout else {
            return None;
        };
        (route.consumer == consumer).then(|| frame.kernel.clone())
    })
}
pub(super) fn scoped<T>(
    kernel: &Kernel,
    owner: Handle,
    callout: Callout,
    action: impl FnOnce() -> T,
) -> (T, Frame) {
    struct Pop(bool);
    impl Drop for Pop {
        fn drop(&mut self) {
            if self.0 {
                STACK.with_borrow_mut(|s| {
                    s.pop();
                });
            }
        }
    }
    STACK.with_borrow_mut(|s| {
        s.push(Frame {
            kernel: kernel.clone(),
            owner,
            callout,
            pinned: [0; 8],
            created_mask: 0,
            detail: None,
            diagnostic: None,
        })
    });
    let mut guard = Pop(true);
    let value = action();
    let frame = STACK.with_borrow_mut(|s| s.pop().unwrap());
    guard.0 = false;
    (value, frame)
}
pub(super) fn with_provider<T>(
    owner: Handle,
    f: impl FnOnce(&mut Frame, Route) -> KResult<T>,
) -> KResult<T> {
    STACK.with_borrow_mut(|s| {
        let frame = s
            .last_mut()
            .filter(|f| f.owner == owner)
            .ok_or(WRONG_CONTEXT)?;
        let Callout::Provider(route) = frame.callout else {
            return Err(WRONG_CONTEXT);
        };
        f(frame, route)
    })
}
pub(super) fn detail(owner: Handle, text: String) -> KResult<()> {
    STACK.with_borrow_mut(|s| {
        s.last_mut()
            .filter(|f| f.owner == owner)
            .ok_or(WRONG_CONTEXT)?
            .detail = Some(text);
        Ok(())
    })
}
pub(super) fn set_diagnostic(owner: Handle, failure: Option<(ResultCode, String)>) {
    let record = failure.map(|(code, text)| Failure(owner, code, text));
    STACK.with_borrow_mut(|s| {
        if let Some(f) = s.last_mut() {
            f.diagnostic = record;
        } else {
            OUTER.with_borrow_mut(|outer| *outer = record);
        }
    });
}
pub(super) fn diagnostic(owner: Handle) -> Option<Failure> {
    STACK.with_borrow(|s| match s.last() {
        Some(f) => f.diagnostic.as_ref().filter(|x| x.0 == owner).cloned(),
        None => OUTER.with_borrow(|o| o.as_ref().filter(|x| x.0 == owner).cloned()),
    })
}
