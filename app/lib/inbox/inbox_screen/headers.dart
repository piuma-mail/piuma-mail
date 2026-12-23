part of '../inbox_screen.dart';

/// The head of a group's Inbox, as on `GroupsSidebar`: its dot and name,
/// how many addresses and unread, and "Only fatture@…" while one address
/// shows.
class _GroupHeader extends StatelessWidget {
  const _GroupHeader({
    required this.group,
    required this.scope,
    required this.unread,
    required this.onClear,
  });

  final MailGroup group;
  final GroupScope scope;
  final int unread;
  final VoidCallback onClear;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(22, 22, 22, 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Container(
                width: 12,
                height: 12,
                decoration: BoxDecoration(
                  color: group.color,
                  shape: BoxShape.circle,
                ),
              ),
              const SizedBox(width: 10),
              Flexible(
                child: Semantics(
                  header: true,
                  child: Text(
                    group.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 28,
                      height: 1.1,
                      fontWeight: FontWeight.w600,
                      letterSpacing: -0.84,
                      color: c.fg,
                    ),
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 4),
          Text(
            l.groupUnreadLine(group.addresses.length, unread),
            style: TextStyle(fontSize: 13, color: c.muted),
          ),
          if (scope.address case final email?) ...[
            const SizedBox(height: 14),
            PiumaPressable(
              onTap: onClear,
              semanticLabel: l.groupOnlyClear(bidiArg(context, email)),
              child: ExcludeSemantics(
                child: Container(
                  height: 30,
                  padding: const EdgeInsetsDirectional.only(start: 12, end: 8),
                  decoration: BoxDecoration(
                    color: c.chip,
                    borderRadius: BorderRadius.circular(PiumaRadius.pill),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Flexible(
                        child: Text(
                          l.groupOnly(bidiArg(context, email)),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(fontSize: 13, color: c.fg),
                        ),
                      ),
                      const SizedBox(width: 6),
                      PiumaIconView(PiumaIcon.close, size: 14, color: c.muted),
                    ],
                  ),
                ),
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class _ListHeader extends StatelessWidget {
  const _ListHeader({
    required this.source,
    required this.unread,
    this.folder = MailFolder.inbox,
    this.account,
    this.mailbox,
    this.onShowAll,
    this.picked = 0,
    this.total = 0,
    this.onPickAll,
    this.onUnpickAll,
    this.label,
    this.labelAccounts = 0,
    this.trailing,
  });

  final MailSource source;
  final int unread;
  final MailFolder folder;

  /// At the end of the line: the accounts and Compose on `TabletPortrait`.
  final Widget? trailing;

  /// The label whose emails the list shows: its dot and name are the
  /// title, "46 emails · 3 accounts" beside it.
  final MailLabel? label;
  final int labelAccounts;

  /// The one account the list shows, with Show all; null for every one.
  final MailAccount? account;
  final VoidCallback? onShowAll;

  /// The name of the account's own folder shown, if one is: it is the
  /// title, and the account is named beside it.
  final String? mailbox;

  /// While rows are picked: a select-all box before the title, "3 of 7
  /// selected" and Deselect, as in `DesktopSelect`.
  final int picked;
  final int total;
  final VoidCallback? onPickAll;
  final VoidCallback? onUnpickAll;

  String _title(AppLocalizations l) =>
      label?.name ??
      mailbox ??
      switch (folder) {
        MailFolder.inbox => l.inbox,
        MailFolder.sent => l.folderSent,
        MailFolder.archive => l.folderArchive,
        MailFolder.drafts => l.folderDrafts,
        MailFolder.newsletters => l.folderNewsletters,
        MailFolder.snoozed => l.folderSnoozed,
        MailFolder.waiting => l.folderWaiting,
        MailFolder.vault => l.folderVault,
        MailFolder.attachments => l.folderAttachments,
        MailFolder.label => l.labelsHeading,
        MailFolder.starred => l.folderStarred,
      };

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final number = NumberFormat.decimalPattern(
      Localizations.localeOf(context).toLanguageTag(),
    );
    return Padding(
      padding: const EdgeInsets.fromLTRB(22, 22, 22, 6),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.baseline,
        textBaseline: TextBaseline.alphabetic,
        children: [
          if (picked > 0) ...[
            Transform.translate(
              offset: towardStart(context, 8),
              child: Semantics(
                checked: picked >= total,
                mixed: picked < total,
                label: l.selectAll,
                child: PiumaPressable(
                  onTap: onPickAll,
                  child: SizedBox.square(
                    dimension: 32,
                    child: Center(
                      child: PickBox(
                        on: picked >= total,
                        some: picked < total,
                        size: 18,
                      ),
                    ),
                  ),
                ),
              ),
            ),
            const SizedBox(width: 2),
          ],
          Text.rich(
            TextSpan(
              children: [
                if (label case final label? when picked == 0)
                  WidgetSpan(
                    alignment: PlaceholderAlignment.middle,
                    child: Container(
                      width: 12,
                      height: 12,
                      margin: const EdgeInsetsDirectional.only(end: 10),
                      decoration: BoxDecoration(
                        color: labelTint(context, label.color).$2,
                        shape: BoxShape.circle,
                      ),
                    ),
                  ),
                TextSpan(text: _title(l)),
              ],
            ),
            style: TextStyle(
              fontSize: 28,
              height: 1.1,
              fontWeight: FontWeight.w600,
              letterSpacing: -0.84,
              color: c.fg,
            ),
          ),
          const SizedBox(width: 12),
          if (picked > 0) ...[
            Expanded(
              child: Text(
                l.pickedOf(picked, total),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 13, color: c.muted),
              ),
            ),
            PiumaPressable(
              onTap: onUnpickAll,
              semanticLabel: l.deselect,
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 10),
                child: ExcludeSemantics(
                  child: Text(
                    l.deselect,
                    style: TextStyle(fontSize: 13, color: c.accentText),
                  ),
                ),
              ),
            ),
          ] else if (account case final a?) ...[
            Expanded(
              child: Text.rich(
                TextSpan(
                  children: [
                    WidgetSpan(
                      alignment: PlaceholderAlignment.middle,
                      child: Container(
                        width: 8,
                        height: 8,
                        margin: const EdgeInsetsDirectional.only(end: 6),
                        decoration: BoxDecoration(
                          color: a.color,
                          shape: BoxShape.circle,
                        ),
                      ),
                    ),
                    TextSpan(
                      text: mailbox == null
                          ? l.accountOnly(bidiArg(context, a.name))
                          : a.name,
                    ),
                  ],
                ),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 13, color: c.muted),
              ),
            ),
            if (onShowAll case final showAll? when mailbox == null)
              PiumaPressable(
                onTap: showAll,
                semanticLabel: l.showAllAccounts,
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 10),
                  child: ExcludeSemantics(
                    child: Text(
                      l.showAllAccounts,
                      style: TextStyle(fontSize: 13, color: c.accentText),
                    ),
                  ),
                ),
              ),
          ] else
            Expanded(
              child: ValueListenableBuilder<SyncStatus>(
                valueListenable: source.status,
                builder: (context, s, _) {
                  final (text, color) = switch (s.phase) {
                    SyncPhase.downloading => (
                      l.downloading(
                        number.format(s.done),
                        number.format(s.total),
                      ),
                      c.muted,
                    ),
                    SyncPhase.offline => (l.offline, c.warn),
                    SyncPhase.signInFailed => (l.signInFailed, c.danger),
                    SyncPhase.idle => (
                      switch (folder) {
                        MailFolder.inbox => l.inboxSummary(
                          source.accounts.length,
                          unread,
                        ),
                        MailFolder.waiting => l.waitingSummary(total),
                        MailFolder.label when labelAccounts > 1 =>
                          '${l.labelEmails(total)} · '
                              '${l.labelAccounts(labelAccounts)}',
                        MailFolder.label => l.labelEmails(total),
                        _ => l.folderSummary(source.accounts.length),
                      },
                      c.muted,
                    ),
                  };
                  return Text(
                    text,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(fontSize: 13, color: color),
                  );
                },
              ),
            ),
          ?trailing,
        ],
      ),
    );
  }
}
