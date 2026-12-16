use super::super::idle::Borrower;
use super::*;
use agentsdock_providers::codex::runtime::Runtime;
/// Internal task adapter port. Keep this lease through every returned native
/// turn/callback/control lifetime; no unleased runtime reaches public routes.
pub struct Lease {
    id: String,
    pub(super) generation: Arc<Generation>,
    borrower: Borrower,
}
impl Lease {
    pub(super) fn new(id: String, generation: Arc<Generation>, borrower: Borrower) -> Self {
        Self {
            id,
            generation,
            borrower,
        }
    }
    pub fn session(&self) -> &str {
        &self.id
    }
    pub fn generation(&self) -> u64 {
        self.generation.id
    }
    pub fn runtime(&self) -> Result<&Runtime> {
        self.generation.idle.runtime(&self.borrower)
    }
}
