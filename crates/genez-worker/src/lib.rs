//! Shared version contract. No engine and no operating-system bindings.
pub const PROTOCOL: u32 = 3;
pub const POLICY: u32 = 6;
/// Maximum number of broker requests a renderer may have on the wire.
/// The host shares the same number of blocking I/O slots across all pages.
pub const BROKER_SLOTS: usize = 4;
pub const BROKER_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Servo,
    Script,
    Page,
    Inventory,
}
impl Role {
    pub const HOST_ROLES: [Self; 3] = [Self::Script, Self::Page, Self::Inventory];
    pub fn name(self) -> &'static str {
        match self {
            Self::Servo => "servo",
            Self::Script => "script",
            Self::Page => "page",
            Self::Inventory => "inventory",
        }
    }
    pub fn token(self, sandbox: bool) -> String {
        format!(
            "GZ/{PROTOCOL}/{}/{}",
            self.name(),
            if sandbox { POLICY } else { 0 }
        )
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn tokens_distinguish_role_version_and_enforcement() {
        use super::Role;
        assert_ne!(Role::Page.token(true), Role::Page.token(false));
        assert_ne!(Role::Script.token(true), Role::Page.token(true));
        assert_ne!(Role::Servo.token(true), Role::Inventory.token(true));
    }
}
