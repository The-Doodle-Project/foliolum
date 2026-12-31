//! What the backend keeps: people (by Claviger `sub`), parishes, who belongs to which, invite links
//! and the templates a parish shares. [`Store`] is the contract; [`Memory`] backs the tests and
//! `crate::pg::Pg` the service.
use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;

use serde::Serialize;
use uuid::Uuid;

use crate::limits::{ACCOUNT_BYTES, PARISHES_PER_PERSON, TEMPLATES_PER_PARISH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Member,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Member => "member",
        }
    }
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "admin" => Some(Role::Admin),
            "member" => Some(Role::Member),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Membership {
    pub id: Uuid,
    pub name: String,
    pub role: Role,
}

/// One person in a parish, as its admins see them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Member {
    pub sub: String,
    /// Empty when the account has no name (an email is never used as one).
    pub name: String,
    pub role: Role,
}

/// An invite link that still works. Only its hash is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invite {
    pub hash: Vec<u8>,
    pub expires: i64,
    pub uses_left: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TemplateInfo {
    pub id: Uuid,
    pub name: String,
    /// The name of whoever saved it last.
    pub saved_by: String,
    /// Seconds since 1970.
    pub updated: i64,
    pub size: i64,
    #[serde(skip)]
    pub saved_by_sub: String,
    /// Whether the caller saved it last. Set by the list handler.
    pub mine: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template {
    pub parish: Uuid,
    pub name: String,
    pub saved_by_sub: String,
    pub document: Vec<u8>,
}

/// What became of a save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    As(Uuid),
    /// Someone else saved the template of that name, and the caller may not replace theirs.
    NotTheirs,
    /// The name is new and the parish already keeps [`TEMPLATES_PER_PARISH`].
    Full,
    /// The caller's saved templates, in all parishes, would pass [`ACCOUNT_BYTES`].
    OverQuota,
}

impl Saved {
    pub fn id(self) -> Option<Uuid> {
        match self {
            Saved::As(id) => Some(id),
            Saved::NotTheirs | Saved::Full | Saved::OverQuota => None,
        }
    }
}

#[derive(Debug)]
pub enum InviteError {
    /// No such invite, or it has run out or expired.
    Gone,
    Store(String),
}

/// A write the store refuses on the caller's standing, checked in the same transaction as the write.
#[derive(Debug)]
pub enum Guarded {
    /// Not allowed: for an invite, the caller is no admin of the parish; for leaving, the caller is its last admin;
    /// for removing a member, the caller is no admin or the other person is one; for starting a parish, the
    /// caller has started [`PARISHES_PER_PERSON`].
    Refused,
    Store(String),
}

pub type Result<T> = std::result::Result<T, String>;

/// The backend's storage. Every method is one transaction.
pub trait Store: Send + Sync + 'static {
    fn upsert_user(&self, sub: &str, email: &str, name: &str) -> impl Future<Output = Result<()>> + Send;
    fn memberships(&self, sub: &str) -> impl Future<Output = Result<Vec<Membership>>> + Send;
    fn role(&self, sub: &str, parish: Uuid) -> impl Future<Output = Result<Option<Role>>> + Send;
    fn parishes_created(&self, sub: &str) -> impl Future<Output = Result<i64>> + Send;
    /// Starts a parish with `sub` as its admin; the limit is checked in the same transaction.
    fn create_parish(&self, sub: &str, name: &str) -> impl Future<Output = std::result::Result<Membership, Guarded>> + Send;
    /// The parish's people, admins first.
    fn members(&self, parish: Uuid) -> impl Future<Output = Result<Vec<Member>>> + Send;
    /// Removes a member who is no admin, and ends the parish's invite links so they can't walk back in.
    fn remove_member(&self, admin: &str, parish: Uuid, sub: &str) -> impl Future<Output = std::result::Result<(), Guarded>> + Send;
    /// The invite links that still work at `now`, the soonest to expire first.
    fn invites(&self, parish: Uuid, now: i64) -> impl Future<Output = Result<Vec<Invite>>> + Send;
    /// False if the parish has no such invite.
    fn revoke_invite(&self, parish: Uuid, hash: &[u8]) -> impl Future<Output = Result<bool>> + Send;
    /// The name of the parish a working invite joins.
    fn invite_parish(&self, hash: [u8; 32], now: i64) -> impl Future<Output = Result<Option<String>>> + Send;
    /// Records an invite made by `sub`, who must be an admin of the parish (else [`Guarded::Refused`]).
    fn create_invite(
        &self,
        parish: Uuid,
        sub: &str,
        hash: [u8; 32],
        expires: i64,
        uses: i32,
    ) -> impl Future<Output = std::result::Result<(), Guarded>> + Send;
    /// Joins `sub` to the invite's parish as a member (kept as admin if they already are one) and
    /// uses the invite up by one.
    fn accept_invite(&self, hash: [u8; 32], sub: &str, now: i64) -> impl Future<Output = std::result::Result<Membership, InviteError>> + Send;
    /// Removes `sub` from the parish, unless they are its last admin ([`Guarded::Refused`]).
    fn leave(&self, sub: &str, parish: Uuid) -> impl Future<Output = std::result::Result<(), Guarded>> + Send;
    fn templates(&self, parish: Uuid) -> impl Future<Output = Result<Vec<TemplateInfo>>> + Send;
    /// Saves a template under `name`, replacing the parish's template of that name (another person's
    /// only when `any`). The limits and the saver are checked in the same transaction as the write.
    fn put_template(&self, parish: Uuid, sub: &str, name: &str, document: &[u8], now: i64, any: bool) -> impl Future<Output = Result<Saved>> + Send;
    fn template(&self, id: Uuid) -> impl Future<Output = Result<Option<Template>>> + Send;
    /// Deletes the template if `sub` saved it last, or whatever its saver when `any`, checked in the
    /// same write. False if nothing was deleted.
    fn delete_template(&self, id: Uuid, sub: &str, any: bool) -> impl Future<Output = Result<bool>> + Send;
    fn ready(&self) -> impl Future<Output = bool> + Send;
}

/// Everything in memory, for the tests.
#[derive(Default)]
pub struct Memory(Mutex<Mem>);

#[derive(Default)]
struct Mem {
    users: HashMap<String, (String, String)>,
    parishes: HashMap<Uuid, (String, String)>,
    members: HashMap<(Uuid, String), Role>,
    /// Hash to (parish, expires, uses left, created by).
    invites: HashMap<[u8; 32], (Uuid, i64, i32, String)>,
    templates: HashMap<Uuid, (Template, i64)>,
}

impl Memory {
    /// Makes `sub` an admin of `parish` (the API has no way to promote yet; the tests need two admins).
    pub fn make_admin(&self, parish: Uuid, sub: &str) {
        self.with(|m| m.members.insert((parish, sub.to_string()), Role::Admin));
    }

    fn with<T>(&self, f: impl FnOnce(&mut Mem) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl Store for Memory {
    async fn upsert_user(&self, sub: &str, email: &str, name: &str) -> Result<()> {
        self.with(|m| m.users.insert(sub.into(), (email.into(), name.into())));
        Ok(())
    }
    async fn memberships(&self, sub: &str) -> Result<Vec<Membership>> {
        Ok(self.with(|m| {
            let mut v: Vec<Membership> = m
                .members
                .iter()
                .filter(|((_, s), _)| s == sub)
                .map(|((p, _), r)| Membership { id: *p, name: m.parishes[p].0.clone(), role: *r })
                .collect();
            v.sort_by(|a, b| a.name.cmp(&b.name));
            v
        }))
    }
    async fn role(&self, sub: &str, parish: Uuid) -> Result<Option<Role>> {
        Ok(self.with(|m| m.members.get(&(parish, sub.to_string())).copied()))
    }
    async fn parishes_created(&self, sub: &str) -> Result<i64> {
        Ok(self.with(|m| m.parishes.values().filter(|(_, by)| by == sub).count() as i64))
    }
    async fn create_parish(&self, sub: &str, name: &str) -> std::result::Result<Membership, Guarded> {
        let id = Uuid::new_v4();
        self.with(|m| {
            if m.parishes.values().filter(|(_, by)| by == sub).count() as i64 >= PARISHES_PER_PERSON {
                return Err(Guarded::Refused);
            }
            m.parishes.insert(id, (name.into(), sub.into()));
            m.members.insert((id, sub.into()), Role::Admin);
            Ok(Membership { id, name: name.into(), role: Role::Admin })
        })
    }
    async fn members(&self, parish: Uuid) -> Result<Vec<Member>> {
        Ok(self.with(|m| {
            let name = |sub: &str| m.users.get(sub).map(|u| u.1.clone()).filter(|n| !n.contains('@')).unwrap_or_default();
            let mut v: Vec<Member> =
                m.members.iter().filter(|((p, _), _)| *p == parish).map(|((_, s), r)| Member { sub: s.clone(), name: name(s), role: *r }).collect();
            v.sort_by(|a, b| (a.role != Role::Admin, &a.name, &a.sub).cmp(&(b.role != Role::Admin, &b.name, &b.sub)));
            v
        }))
    }
    async fn remove_member(&self, admin: &str, parish: Uuid, sub: &str) -> std::result::Result<(), Guarded> {
        self.with(|m| {
            let key = (parish, sub.to_string());
            if m.members.get(&(parish, admin.to_string())) != Some(&Role::Admin) || m.members.get(&key) == Some(&Role::Admin) {
                return Err(Guarded::Refused);
            }
            if m.members.remove(&key).is_some() {
                m.invites.retain(|_, i| i.0 != parish);
            }
            Ok(())
        })
    }
    async fn invites(&self, parish: Uuid, now: i64) -> Result<Vec<Invite>> {
        Ok(self.with(|m| {
            let live = m.invites.iter().filter(|(_, (p, expires, uses, _))| *p == parish && *expires > now && *uses > 0);
            let mut v: Vec<Invite> =
                live.map(|(h, (_, expires, uses, _))| Invite { hash: h.to_vec(), expires: *expires, uses_left: *uses }).collect();
            v.sort_by(|a, b| (a.expires, &a.hash).cmp(&(b.expires, &b.hash)));
            v
        }))
    }
    async fn revoke_invite(&self, parish: Uuid, hash: &[u8]) -> Result<bool> {
        Ok(self.with(|m| {
            let Ok(key) = <[u8; 32]>::try_from(hash) else { return false };
            m.invites.get(&key).is_some_and(|i| i.0 == parish) && m.invites.remove(&key).is_some()
        }))
    }
    async fn invite_parish(&self, hash: [u8; 32], now: i64) -> Result<Option<String>> {
        Ok(self.with(|m| {
            let (parish, _, _, _) = m.invites.get(&hash).filter(|i| i.1 > now && i.2 > 0)?;
            m.parishes.get(parish).map(|p| p.0.clone())
        }))
    }
    async fn create_invite(&self, parish: Uuid, sub: &str, hash: [u8; 32], expires: i64, uses: i32) -> std::result::Result<(), Guarded> {
        self.with(|m| {
            if m.members.get(&(parish, sub.to_string())) != Some(&Role::Admin) {
                return Err(Guarded::Refused);
            }
            m.invites.insert(hash, (parish, expires, uses, sub.to_string()));
            Ok(())
        })
    }
    async fn accept_invite(&self, hash: [u8; 32], sub: &str, now: i64) -> std::result::Result<Membership, InviteError> {
        self.with(|m| {
            let Some((parish, expires, uses, _)) = m.invites.get_mut(&hash) else { return Err(InviteError::Gone) };
            if *expires <= now || *uses <= 0 {
                return Err(InviteError::Gone);
            }
            *uses -= 1;
            let parish = *parish;
            let role = *m.members.entry((parish, sub.into())).or_insert(Role::Member);
            Ok(Membership { id: parish, name: m.parishes[&parish].0.clone(), role })
        })
    }
    async fn leave(&self, sub: &str, parish: Uuid) -> std::result::Result<(), Guarded> {
        self.with(|m| {
            let key = (parish, sub.to_string());
            if m.members.get(&key) == Some(&Role::Admin) && m.members.iter().filter(|((p, _), r)| *p == parish && **r == Role::Admin).count() == 1 {
                return Err(Guarded::Refused);
            }
            m.members.remove(&key);
            Ok(())
        })
    }
    async fn templates(&self, parish: Uuid) -> Result<Vec<TemplateInfo>> {
        Ok(self.with(|m| {
            let mut v: Vec<TemplateInfo> = m
                .templates
                .iter()
                .filter(|(_, (t, _))| t.parish == parish)
                .map(|(id, (t, at))| TemplateInfo {
                    id: *id,
                    name: t.name.clone(),
                    // As in Pg: an email stored as a name is never shown.
                    saved_by: m.users.get(&t.saved_by_sub).map(|u| u.1.clone()).filter(|n| !n.contains('@')).unwrap_or_default(),
                    updated: *at,
                    size: t.document.len() as i64,
                    saved_by_sub: t.saved_by_sub.clone(),
                    mine: false,
                })
                .collect();
            v.sort_by(|a, b| a.name.cmp(&b.name));
            v
        }))
    }
    async fn put_template(&self, parish: Uuid, sub: &str, name: &str, document: &[u8], now: i64, any: bool) -> Result<Saved> {
        Ok(self.with(|m| {
            let found = m.templates.iter().find(|(_, (t, _))| t.parish == parish && t.name == name);
            if !any && found.is_some_and(|(_, (t, _))| t.saved_by_sub != sub) {
                return Saved::NotTheirs;
            }
            if found.is_none() && m.templates.values().filter(|(t, _)| t.parish == parish).count() >= TEMPLATES_PER_PARISH {
                return Saved::Full;
            }
            let replaced = found.map(|(id, _)| *id);
            let others = m.templates.iter().filter(|(id, (t, _))| t.saved_by_sub == sub && Some(**id) != replaced);
            if others.map(|(_, (t, _))| t.document.len() as u64).sum::<u64>() + document.len() as u64 > ACCOUNT_BYTES {
                return Saved::OverQuota;
            }
            let id = found.map(|(id, _)| *id).unwrap_or_else(Uuid::new_v4);
            m.templates.insert(id, (Template { parish, name: name.into(), saved_by_sub: sub.into(), document: document.to_vec() }, now));
            Saved::As(id)
        }))
    }
    async fn template(&self, id: Uuid) -> Result<Option<Template>> {
        Ok(self.with(|m| m.templates.get(&id).map(|(t, _)| t.clone())))
    }
    async fn delete_template(&self, id: Uuid, sub: &str, any: bool) -> Result<bool> {
        Ok(self.with(|m| {
            let theirs = m.templates.get(&id).is_some_and(|(t, _)| any || t.saved_by_sub == sub);
            theirs && m.templates.remove(&id).is_some()
        }))
    }
    async fn ready(&self) -> bool {
        true
    }
}
