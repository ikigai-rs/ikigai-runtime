//! **`ikigai-runtime serve <declaration>`**: run apps from a Turtle declaration, with no Rust to
//! write. The declaration names each app's artifact by pinned digest, its world, its import
//! bindings, which exports are writes and whether it is pure, the routes, and grant CEILINGS.
//! Authority never comes from it: what an app holds is the least of the config home's grant
//! ([`grants`]), the declaration's ceiling and the caller. Editing the file changes the running
//! host ([`host::Watch`]); a file that does not validate changes nothing.

pub mod declaration;
pub mod grants;
pub mod host;
pub mod report;

pub use declaration::{parse, AppDeclaration, DeclError, Declaration, RT};
pub use grants::{holds, ConfigGrants, GRANTS_FILE};
pub use host::{DeclarationFile, Host, Watch};
