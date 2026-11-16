//! Each app's setup problem: what its files say, judged together with the variables set where the client
//! runs it.

use hotswap_core::model::App;
use hotswap_core::setup::{self, Setup, SetupProblem};

use crate::engine::Engine;
use crate::ports::{LoginSlot, Ports};

impl<P: Ports> Engine<P> {
    /// The app's setup problem now. `set_variables` names the variables set where the client runs the app.
    pub(crate) async fn setup_problem(&self, app: App, set_variables: &[String]) -> Option<SetupProblem> {
        setup::problem(&self.read_setup(app).await, set_variables)
    }

    /// What the app's files say about its setup, or why they couldn't be read.
    pub(crate) async fn read_setup(&self, app: App) -> Result<Setup, String> {
        self.ports
            .login_slot(app)
            .setup()
            .await
            .map_err(|error| error.to_string())
    }
}
