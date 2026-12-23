//! The account's folders on the server: finding, listing, making, changing
//! and deleting them, and how full the mailbox is.

use std::collections::HashSet;
use std::sync::Mutex;

use async_imap::types::NameAttribute;
use futures::TryStreamExt;

use crate::model::{AccountId, Folder};
use crate::store::Store;

use super::folder_names::{
    is_space_folder, is_special, new_folder_name, own_folders, pick_folder, shown_name,
    space_folder_in, utf7_encode, FolderRole, Listed,
};
use super::sync_round::Round;
use super::uid_commands::{expunge_only, uid_set};
use super::{lock, Connection, ImapError, Result};

impl Connection {
    /// The folder for `role` among `names`: the person's choice when it
    /// is still there, else the one marked for it, else a usual name.
    fn pick(&self, names: &[async_imap::types::Name], role: FolderRole) -> Option<String> {
        let chosen = self.roles.iter().find(|(r, _)| *r == role);
        if let Some((_, m)) = chosen {
            if names.iter().any(|n| n.name() == m) {
                return Some(m.clone());
            }
        }
        pick_folder(names, role)
    }

    /// The folder for a role: the one marked for it (RFC 6154), else one
    /// with a usual name, else a new folder with the first usual name.
    /// The spam folder is never made: without one, this fails.
    pub async fn folder(&mut self, role: FolderRole) -> Result<String> {
        let names = self.list().await?;
        if let Some(name) = self.pick(&names, role) {
            return Ok(name);
        }
        if role == FolderRole::Junk {
            return Err(ImapError::NoFolder);
        }
        let name = new_folder_name(&names, role.markers().1[0]);
        self.session()?.create(&name).await?;
        Ok(name)
    }

    /// Makes a folder of the account's own, at the top, and lists it at
    /// once. Returns its server name.
    pub async fn create_folder(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        name: &str,
    ) -> Result<String> {
        let names = self.list().await?;
        let mailbox = new_folder_name(&names, &utf7_encode(name.trim()));
        let delimiter = names
            .iter()
            .find_map(|n| n.delimiter())
            .unwrap_or_default()
            .to_owned();
        self.session()?.create(&mailbox).await?;
        // Shown everywhere: a folder made and not subscribed is hidden by
        // many apps. A server without subscriptions shows it anyway.
        self.session()?.subscribe(&mailbox).await.ok();
        lock(store).add_account_folder(
            account,
            &crate::AccountFolder {
                mailbox: mailbox.clone(),
                name: name.trim().to_owned(),
                depth: 0,
                selectable: true,
                unread: 0,
                total: 0,
                subscribed: true,
                delimiter,
            },
        )?;
        Ok(mailbox)
    }

    /// The folder with a job, when the account has one.
    pub async fn find_folder(&mut self, role: FolderRole) -> Result<Option<String>> {
        let names = self.list().await?;
        Ok(self.pick(&names, role))
    }

    pub(super) async fn list(&mut self) -> Result<Vec<async_imap::types::Name>> {
        Ok(self
            .session()?
            .list(Some(""), Some("*"))
            .await?
            .try_collect()
            .await?)
    }

    /// Finds Sent, Archive and Drafts, remembers them, and brings them up
    /// to date.
    pub async fn sync_folders(&mut self, store: &Mutex<Store>, account: AccountId) -> Result<()> {
        self.sync_folders_round(store, account, Round::WHOLE)
            .await
            .map(|_| ())
    }

    /// One round of [`Self::sync_folders`]. Returns how many messages are
    /// left to download in them.
    pub async fn sync_folders_round(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        round: Round,
    ) -> Result<usize> {
        self.folders_round(store, account, Some(round)).await
    }

    /// The account's folders as the server lists them now, with their
    /// counts, and no message downloaded: quick, for "Move to…" to offer a
    /// folder made elsewhere a moment ago.
    pub async fn refresh_folder_list(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
    ) -> Result<()> {
        self.folders_round(store, account, None).await.map(|_| ())
    }

    /// [`Self::sync_folders_round`], or only the list without `round`.
    async fn folders_round(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        round: Option<Round>,
    ) -> Result<usize> {
        self.learn_roles(store, account)?;
        let names = self.list().await?;
        // Subscribed folders show; the others on demand. A server where
        // nothing is subscribed shows everything, as before.
        let subscribed: HashSet<String> = match self.session()?.lsub(Some(""), Some("*")).await {
            Ok(stream) => stream
                .try_collect::<Vec<_>>()
                .await
                .unwrap_or_default()
                .iter()
                .map(|n| n.name().to_owned())
                .collect(),
            Err(_) => HashSet::new(),
        };
        let trash = self.pick(&names, FolderRole::Trash);
        let junk = self.pick(&names, FolderRole::Junk);
        let mut skip: HashSet<String> = trash.iter().chain(junk.iter()).cloned().collect();
        skip.extend(self.roles.iter().map(|(_, m)| m.clone()));
        {
            let store = lock(store);
            // Report spam moves mail there; the app offers it only when
            // found. Delete in either deletes for good.
            store.set_junk_mailbox(account, junk.as_deref())?;
            store.set_trash_mailbox(account, trash.as_deref())?;
            // Every folder, for the person to give one a job.
            store.set_server_folders(
                account,
                &names
                    .iter()
                    .filter(|n| !is_space_folder(n.name()))
                    .filter(|n| !n.attributes().contains(&NameAttribute::NoSelect))
                    .map(|n| (n.name().to_owned(), shown_name(n)))
                    .collect::<Vec<_>>(),
            )?;
        }
        // The sync space's folder stays hidden.
        skip.insert(crate::space::FOLDER.to_owned());
        skip.extend(space_folder_in(&names));
        let mut more = 0;
        for (role, folder) in [
            (FolderRole::Sent, Folder::Sent),
            (FolderRole::Archive, Folder::Archive),
            (FolderRole::Drafts, Folder::Drafts),
            (FolderRole::Snoozed, Folder::Snoozed),
        ] {
            let Some(name) = self.pick(&names, role) else {
                continue;
            };
            skip.insert(name.clone());
            lock(store).set_folder_role(account, folder, &name)?;
            if let Some(round) = round {
                more += self
                    .sync_round(store, account, &name, round, |_, _| {})
                    .await?
                    .more;
            }
        }
        let listed: Vec<Listed> = names
            .iter()
            .filter(|n| !n.attributes().iter().any(is_special))
            .map(|n| Listed {
                subscribed: subscribed.is_empty() || subscribed.contains(n.name()),
                name: n.name().to_owned(),
                delimiter: n.delimiter().map(str::to_owned),
                selectable: !n.attributes().contains(&NameAttribute::NoSelect)
                    && !n
                        .attributes()
                        .iter()
                        .any(|a| matches!(a, NameAttribute::Extension(e) if e.eq_ignore_ascii_case("\\NonExistent"))),
            })
            .collect();
        let mut folders = own_folders(&listed, &skip);
        let session = self.session()?;
        for f in folders.iter_mut().filter(|f| f.selectable) {
            if let Ok(status) = session.status(&f.mailbox, "(MESSAGES UNSEEN)").await {
                f.unread = status.unseen.unwrap_or_default();
                f.total = status.exists;
            }
        }
        lock(store).set_account_folders(account, &folders)?;
        Ok(more)
    }

    /// How many messages `mailbox` holds on the server, and its UIDNEXT:
    /// what [`Self::empty`] stops below.
    pub async fn count(&mut self, mailbox: &str) -> Result<(u32, Option<u32>)> {
        let status = self
            .session()?
            .status(mailbox, "(MESSAGES UIDNEXT)")
            .await?;
        Ok((status.exists, status.uid_next))
    }

    /// Renames, deletes, subscribes to or unsubscribes from one of the
    /// account's own folders. Deleting first moves its mail, and its
    /// subfolders' mail, to Trash.
    pub async fn change_folder(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        change: &crate::pending::FolderChange,
    ) -> Result<()> {
        use crate::pending::FolderChange;
        match change {
            FolderChange::Rename(to) => {
                if to == mailbox {
                    return Ok(());
                }
                // Subscriptions don't follow the name on every server: a
                // shown folder stays shown, a hidden one hidden.
                let subscribed = match self.session()?.lsub(Some(""), Some(mailbox)).await {
                    Ok(stream) => stream
                        .try_collect::<Vec<_>>()
                        .await
                        .unwrap_or_default()
                        .iter()
                        .any(|n| n.name() == mailbox),
                    Err(_) => false,
                };
                self.session()?.rename(mailbox, to).await?;
                if subscribed {
                    self.session()?.unsubscribe(mailbox).await.ok();
                    self.session()?.subscribe(to).await.ok();
                }
                Ok(())
            }
            FolderChange::Subscribe(true) => Ok(self.session()?.subscribe(mailbox).await?),
            FolderChange::Subscribe(false) => Ok(self.session()?.unsubscribe(mailbox).await?),
            FolderChange::Delete => self.delete_folder(store, account, mailbox).await,
        }
    }

    /// Deletes a folder and its subfolders, deepest first, after moving
    /// their mail to Trash.
    async fn delete_folder(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
    ) -> Result<()> {
        self.learn_roles(store, account)?;
        let names = self.list().await?;
        let Some(folder) = names.iter().find(|n| n.name() == mailbox) else {
            // Already gone.
            return Ok(());
        };
        let mut gone: Vec<(String, bool)> = vec![(
            mailbox.to_owned(),
            !folder.attributes().contains(&NameAttribute::NoSelect),
        )];
        if let Some(d) = folder.delimiter() {
            let prefix = format!("{mailbox}{d}");
            gone.extend(
                names
                    .iter()
                    .filter(|n| n.name().starts_with(&prefix))
                    .map(|n| {
                        (
                            n.name().to_owned(),
                            !n.attributes().contains(&NameAttribute::NoSelect),
                        )
                    }),
            );
        }
        // Never the inbox or a folder with a job, nor one holding them:
        // their mail would go, Trash itself first.
        let special: Vec<String> = [
            FolderRole::Sent,
            FolderRole::Archive,
            FolderRole::Drafts,
            FolderRole::Trash,
            FolderRole::Junk,
            FolderRole::Snoozed,
        ]
        .into_iter()
        .filter_map(|r| self.pick(&names, r))
        .collect();
        if gone
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("INBOX") || special.contains(n))
        {
            return Err(ImapError::Protected);
        }
        // Deepest first.
        gone.sort_by_key(|(n, _)| std::cmp::Reverse(n.len()));
        let trash = self.folder(FolderRole::Trash).await?;
        let (moves, uidplus) = (self.moves, self.uidplus);
        for (name, selectable) in &gone {
            if *selectable {
                let session = self.session()?;
                let selected = session.select(name).await?;
                if selected.exists > 0 {
                    if moves {
                        session.uid_mv("1:*", &trash).await?;
                    } else {
                        let uids: Vec<u32> = session.uid_search("ALL").await?.into_iter().collect();
                        session.uid_copy(uid_set(&uids), &trash).await?;
                        expunge_only(session, &uids, uidplus).await?;
                    }
                }
                session.close().await.ok();
            }
            self.session()?.unsubscribe(name).await.ok();
            self.session()?.delete(name).await?;
            lock(store).clear_mailbox(account, name)?;
        }
        Ok(())
    }

    /// How full the mailbox is (RFC 2087, its storage in bytes), when the
    /// server says.
    pub async fn quota(&mut self) -> Result<Option<(u64, u64)>> {
        if !self.quota {
            return Ok(None);
        }
        let (_, quotas) = self.session()?.get_quota_root("INBOX").await?;
        Ok(quotas
            .iter()
            .flat_map(|q| q.resources.iter())
            .find(|r| r.name == async_imap::types::QuotaResourceName::Storage)
            .filter(|r| r.limit > 0)
            .map(|r| (r.usage.saturating_mul(1024), r.limit.saturating_mul(1024))))
    }
}
