use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer = 1,
    Editor = 2,
    Owner = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Read,
    Write,
    Share,
}

impl Role {
    pub fn from_rank(rank: i64) -> Option<Self> {
        match rank {
            3 => Some(Self::Owner),
            2 => Some(Self::Editor),
            1 => Some(Self::Viewer),
            _ => None,
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "owner" => Some(Self::Owner),
            "editor" => Some(Self::Editor),
            "viewer" => Some(Self::Viewer),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Editor => "editor",
            Self::Viewer => "viewer",
        }
    }

    pub fn can(self, action: Action) -> bool {
        match self {
            Self::Owner => true,
            Self::Editor => matches!(action, Action::Read | Action::Write),
            Self::Viewer => matches!(action, Action::Read),
        }
    }
}

pub fn can(role: Option<Role>, action: Action) -> bool {
    role.is_some_and(|r| r.can(action))
}
