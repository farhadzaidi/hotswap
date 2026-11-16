//! Fakes of every engine port over one scriptable world, a fake clock that runs hours instantly, and a
//! harness that runs the real engine for scenario tests. Also fake Anthropic and OpenAI servers, the apps'
//! login files, the settings that keep a throwaway home away from the real machine, and the live sandbox,
//! which runs the real binary in a throwaway home. Never shipped.

mod fakes;
pub mod guards;
#[cfg(unix)]
pub mod live;
pub mod logins;
mod scenario;
pub mod services;
mod world;

pub use fakes::{
    FakeAnthropic, FakeAppControl, FakeAttachMarkers, FakeClaudeCli, FakeClaudeSessions, FakeClock, FakeLoginSlot,
    FakeOpenAi, FakePorts, FakeProcesses, FakeRemoteConfig, FakeSignInHomes, FakeStore, FakeTranscripts, FakeVault,
    FakeWatcher, REMOTE_CONFIG,
};
pub use scenario::{
    Hold, PendingHook, PendingRequest, Reply, Reported, Scenario, Subscription, Verdict, by_name, codex_stop, entry,
    environment, headless, name, stop, stop_failure, use_request,
};
pub use world::{
    Action, CODEX_PROGRAM, FakeJob, REFRESH_LIFETIME, RemoteWorld, Resumed, UsageAnswer, World, codex_limit_line, key,
};
