//! `setup --with-codegraph`: the optional engine for call relationships. A
//! failed download is reported with the command to retry and never fails the
//! installation.

use crate::codegraph_provider::bundle::{self, Installed};

use super::Action;

const NAME: &str = "codegraph";

pub(super) fn install() -> Action {
    match bundle::install() {
        Ok(Installed::Now(path)) => Action::installed(NAME, &path.display().to_string()),
        Ok(Installed::Already(path)) => Action::already_present(NAME, &path.display().to_string()),
        Err(error) => Action::skipped(
            NAME,
            &error,
            Some(crate::codegraph_provider::INSTALL_COMMAND.into()),
        ),
    }
}
