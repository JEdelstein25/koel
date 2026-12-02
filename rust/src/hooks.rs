//! koel's plugin hooks: app/Hooks (`Action`, `Filter`, `HookRegistry`), the `Hooks` facade and
//! the `add_action`, `do_action`, `add_filter`, `apply_filters`, `remove_action` and
//! `remove_filter` helpers of app/Helpers.php.
//!
//! Nothing in koel registers a hook; koel only runs them, so filters hand their value back
//! unchanged and actions do nothing until something registers. The application has one
//! [`HookRegistry`] (registered in `src/app.rs`), so each test's application has its own.
//!
//! PHP's callbacks take `mixed`; here a hook's callbacks are typed. A filter callback is
//! `Fn(T, &A) -> T` and an action callback `Fn(&A)`, where `A` is the extra arguments (`()` for
//! none, a tuple for several). A callback runs only when the call site passes exactly its `T` and
//! `A`; one registered with other types is skipped and logged, where PHP throws a `TypeError`.
//! The call sites and their types:
//!
//! | Hook | Value | Arguments |
//! | --- | --- | --- |
//! | [`Filter::INVITATION_URL`] | `String` | `User` (the invitee) |
//! | [`Filter::PASSWORD_RESET_URL`] | `String` | `User` |
//! | [`Filter::EMAIL_CHANGE_URL`] | `String` | `User` |
//! | [`Filter::LIBRARY_STATISTICS`] | `Vec<LibraryStatistic>` | `User` |
//! | [`Action::APPLICATION_BOOTED`] | | `()` |
//!
//! [`Filter::INITIAL_DATA_FETCHED`] and [`Filter::EMAIL_CHANGE_URL`] have no Rust call site until
//! the initial data route and the email change service move to Rust.

use std::any::{Any, type_name};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use crate::helpers::{TestableIdentifier, Ulid};

/// App\Hooks\Action.
pub struct Action;

impl Action {
    pub const APPLICATION_BOOTED: &'static str = "application-booted";
}

/// App\Hooks\Filter.
pub struct Filter;

impl Filter {
    pub const INITIAL_DATA_FETCHED: &'static str = "initial-data-fetched";
    pub const INVITATION_URL: &'static str = "invitation-url";
    pub const EMAIL_CHANGE_URL: &'static str = "email-change-url";
    pub const PASSWORD_RESET_URL: &'static str = "password-reset-url";
    pub const LIBRARY_STATISTICS: &'static str = "library-statistics";
}

/// The priority a callback gets when PHP's caller leaves it out. Lower runs first.
pub const DEFAULT_PRIORITY: i64 = 10;

/// App\Values\HookHandle: what removes a callback again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookHandle {
    pub hook: String,
    pub id: String,
}

type FilterCallback<T, A> = dyn Fn(T, &A) -> T + Send + Sync;
type ActionCallback<A> = dyn Fn(&A) + Send + Sync;
type Callback = Arc<dyn Any + Send + Sync>;

/// A hook's callbacks by priority, each priority's in the order they came, with their handle IDs.
type ByPriority = BTreeMap<i64, Vec<(String, Callback)>>;

/// The callbacks of one kind (actions or filters), by hook.
#[derive(Default)]
struct Callbacks(Mutex<HashMap<String, ByPriority>>);

impl Callbacks {
    fn add(&self, hook: &str, priority: i64, callback: Callback) -> HookHandle {
        let handle = HookHandle {
            hook: hook.to_owned(),
            id: Ulid::generate(),
        };

        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(handle.hook.clone())
            .or_default()
            .entry(priority)
            .or_default()
            .push((handle.id.clone(), callback));

        handle
    }

    /// The callbacks of `hook` in the order they run, copied so a callback may add or remove hooks.
    fn of(&self, hook: &str) -> Vec<Callback> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(hook)
            .map(|priorities| {
                priorities
                    .values()
                    .flatten()
                    .map(|(_, callback)| Arc::clone(callback))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn remove(&self, handle: &HookHandle) {
        if let Some(priorities) = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&handle.hook)
        {
            for callbacks in priorities.values_mut() {
                callbacks.retain(|(id, _)| *id != handle.id);
            }
        }
    }
}

fn mismatched<T: ?Sized, A: ?Sized>(kind: &str, hook: &str) {
    tracing::error!(
        hook,
        "a {kind} callback registered for other types was skipped: this call passes {} with arguments {}",
        type_name::<T>(),
        type_name::<A>(),
    );
}

/// App\Hooks\HookRegistry.
#[derive(Default)]
pub struct HookRegistry {
    actions: Callbacks,
    filters: Callbacks,
}

impl HookRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// `addAction`: runs `callback` with the arguments of each `do_action(action)`.
    pub fn add_action<A: ?Sized + 'static>(
        &self,
        action: &str,
        priority: i64,
        callback: impl Fn(&A) + Send + Sync + 'static,
    ) -> HookHandle {
        let callback: Arc<ActionCallback<A>> = Arc::new(callback);

        self.actions.add(action, priority, Arc::new(callback))
    }

    /// `doAction`: runs the action's callbacks in priority order.
    pub fn do_action<A: ?Sized + 'static>(&self, action: &str, args: &A) {
        for callback in self.actions.of(action) {
            match callback.downcast_ref::<Arc<ActionCallback<A>>>() {
                Some(callback) => callback(args),
                None => mismatched::<(), A>("action", action),
            }
        }
    }

    /// `addFilter`: passes each `apply_filters(filter)` value through `callback`.
    pub fn add_filter<T: 'static, A: ?Sized + 'static>(
        &self,
        filter: &str,
        priority: i64,
        callback: impl Fn(T, &A) -> T + Send + Sync + 'static,
    ) -> HookHandle {
        let callback: Arc<FilterCallback<T, A>> = Arc::new(callback);

        self.filters.add(filter, priority, Arc::new(callback))
    }

    /// `applyFilters`: hands `value` to each of the filter's callbacks in priority order, each
    /// getting what the one before returned, and returns the last result.
    pub fn apply_filters<T: 'static, A: ?Sized + 'static>(&self, filter: &str, mut value: T, args: &A) -> T {
        for callback in self.filters.of(filter) {
            match callback.downcast_ref::<Arc<FilterCallback<T, A>>>() {
                Some(callback) => value = callback(value, args),
                None => mismatched::<T, A>("filter", filter),
            }
        }

        value
    }

    /// `removeAction`.
    pub fn remove_action(&self, handle: &HookHandle) {
        self.actions.remove(handle);
    }

    /// `removeFilter`.
    pub fn remove_filter(&self, handle: &HookHandle) {
        self.filters.remove(handle);
    }
}

/// The application's registry. Outside an application there is none, and hooks do nothing.
async fn registry() -> Option<laravel::container::Inject<HookRegistry>> {
    laravel::context::Context::current()?;
    laravel::resolve::<HookRegistry>().await.ok()
}

/// `add_action()`.
///
/// # Errors
///
/// Fails outside an application.
pub async fn add_action<A: ?Sized + Sync + 'static>(
    action: &str,
    priority: i64,
    callback: impl Fn(&A) + Send + Sync + 'static,
) -> laravel::Result<HookHandle> {
    Ok(laravel::resolve::<HookRegistry>()
        .await?
        .add_action(action, priority, callback))
}

/// `do_action()`.
pub async fn do_action<A: ?Sized + Sync + 'static>(action: &str, args: &A) {
    if let Some(registry) = registry().await {
        registry.do_action(action, args);
    }
}

/// `add_filter()`.
///
/// # Errors
///
/// Fails outside an application.
pub async fn add_filter<T: Send + 'static, A: ?Sized + Sync + 'static>(
    filter: &str,
    priority: i64,
    callback: impl Fn(T, &A) -> T + Send + Sync + 'static,
) -> laravel::Result<HookHandle> {
    Ok(laravel::resolve::<HookRegistry>()
        .await?
        .add_filter(filter, priority, callback))
}

/// `apply_filters()`.
pub async fn apply_filters<T: Send + 'static, A: ?Sized + Sync + 'static>(filter: &str, value: T, args: &A) -> T {
    match registry().await {
        Some(registry) => registry.apply_filters(filter, value, args),
        None => value,
    }
}

/// `remove_action()`.
pub async fn remove_action(handle: &HookHandle) {
    if let Some(registry) = registry().await {
        registry.remove_action(handle);
    }
}

/// `remove_filter()`.
pub async fn remove_filter(handle: &HookHandle) {
    if let Some(registry) = registry().await {
        registry.remove_filter(handle);
    }
}
