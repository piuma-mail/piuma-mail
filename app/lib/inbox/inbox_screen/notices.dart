part of '../inbox_screen.dart';

// The extension is part of the state it calls `setState` on.
// ignore_for_file: invalid_use_of_protected_member

/// System notifications, the unread badge and the words that tell of an
/// update.
extension _InboxNotices on _InboxScreenState {
  Future<void> _remind() async {
    if (!mounted || widget.source.nativeNotices) return;
    final due = await widget.source.vaultReminders().catchError(
      (Object _) => const <MailNotice>[],
    );
    if (due.isNotEmpty) _notify(due);
  }

  /// After the first account, once: how new mail arrives with the app
  /// closed (`AndroidBackground`), or notification permission on Apple
  /// platforms (deferred past onboarding).
  Future<void> _askBackground() async {
    final source = widget.source;
    if (source.accounts.isEmpty) return;
    if (!source.backgroundChoice) {
      if (needsDarwinNoticePrompt) await askNoticePermission();
      return;
    }
    if (await source.backgroundDelivery() != null || !mounted) return;
    await askBackgroundDelivery(
      context,
      source,
      askNotices: askNoticePermission,
    );
  }

  /// New mail worth it becomes a system notification, one per sender;
  /// the quiet hours take its sound, or hold it back for "While you were
  /// away". While the app lock is on, locked or not, all of it is one
  /// "New messages" ([lockedNotice]).
  void _notify(List<MailNotice> notices) {
    // Android's background service shows them itself.
    if (!mounted || widget.source.nativeNotices) return;
    final l = AppLocalizations.of(context);
    final now = weekMinute(widget.now());
    final locale = Localizations.localeOf(context).toLanguageTag();
    // Reminders, of the Vault and of "Remind me", come as they are.
    bool reminder(MailNotice n) =>
        n.vault != null || n.away != null || n.noReply != null;
    final mail = [
      for (final n in notices)
        if (!reminder(n)) n,
    ];
    var shown = mail;
    try {
      shown = widget.source.quiet(mail, now);
    } catch (_) {
      // Shown as they are.
    }
    final quietNow = widget.source.quietAt(now);
    final out = <SystemNotice>[];
    for (final n in [
      for (final n in notices)
        if (reminder(n)) n,
      ...shown,
    ]) {
      final vault = n.vault;
      final away = n.away;
      if (n.noReply case final r?) {
        out.add(
          SystemNotice(
            id:
                Object.hash('no-reply', n.accountId, n.mailbox, n.uid) &
                0x7fffffff,
            title:
                '${l.remindNoReply(bidiArg(context, n.sender))} · ${remindSent(r.sentDaysAgo, l)}',
            subject: safeBidi(n.subject),
            preview: '',
            payload: '${n.accountId}\n${n.mailbox}\n${n.uid}',
            silent: quietNow,
          ),
        );
        continue;
      }
      out.add(
        SystemNotice(
          id: away != null
              ? Object.hash('away', 0) & 0x7fffffff
              : vault == null
              ? Object.hash(n.accountId, n.senderEmail.toLowerCase()) &
                    0x7fffffff
              : Object.hash('vault', n.accountId, n.mailbox, n.uid) &
                    0x7fffffff,
          title: away != null
              ? l.noticeAwayTitle
              : vault != null
              ? vaultNoticeTitle(l, vault)
              : n.count > 1
              ? l.noticeTitleMany(bidiArg(context, n.sender), n.count)
              : safeBidi(n.sender),
          subject: away != null
              ? awayNoticeDetail(l, away)
              : vault != null
              ? vaultNoticeDetail(l, vault, locale)
              : safeBidi(n.subject),
          preview: safeBidi(n.preview),
          payload: away != null
              ? 'inbox'
              : '${n.accountId}\n${n.mailbox}\n${n.uid}',
          silent: n.silent || (vault != null && quietNow),
          // Buttons would touch only the newest of several.
          buttons: vault == null && away == null && n.count == 1,
        ),
      );
    }
    if (out.isEmpty) return;
    if (lockedNoticeTitle case final title?) {
      notifier.show(lockedNotice(title, silent: out.every((n) => n.silent)));
      return;
    }
    out.forEach(notifier.show);
  }

  /// A clicked notification opens its message in the inbox. A message
  /// being written stays open.
  Future<void> _openNotice(String payload) async {
    final parts = payload.split('\n');
    if (parts.length == 2 && parts[0] == 'account') {
      final id = int.tryParse(parts[1]);
      if (id == null || !mounted) return;
      final here = ModalRoute.of(context);
      Navigator.of(context).popUntil((r) => r == here || r.isFirst);
      await _openSettings(account: id);
      return;
    }
    var row = await _noticeRow(payload);
    if (!mounted || row == null) return;
    // A reminder's email opens as in Waiting, with Write again.
    final key = row.key;
    final back = await widget.source
        .reminded(widget.now())
        .catchError((Object _) => const <MailRow>[]);
    if (!mounted) return;
    row = back.where((r) => r.key == key).firstOrNull ?? row;
    final here = ModalRoute.of(context);
    Navigator.of(context).popUntil((r) => r == here || r.isFirst);
    setState(() {
      _searching = false;
      _picked.clear();
      _folder = MailFolder.inbox;
    });
    _open(row);
  }

  /// The message a notice is about.
  Future<MailRow?> _noticeRow(String payload) async {
    final parts = payload.split('\n');
    if (parts.length != 3) return null;
    final account = int.tryParse(parts[0]);
    final uid = int.tryParse(parts[2]);
    if (account == null || uid == null) return null;
    return widget.source.messageRow(account, parts[1], uid);
  }

  /// A button on a notice for one email, as on `Notifications`: Reply
  /// sends what was typed in the notice (or opens the reply where the
  /// system has no field), Archive and Snooze do what swiping does. Each
  /// marks the message read.
  Future<void> _noticeAction(
    String payload,
    String action,
    String? text,
  ) async {
    final row = await _noticeRow(payload);
    if (!mounted || row == null) return;
    await widget.source.setSeen([row], true).catchError((Object _) {});
    if (!mounted) return;
    switch (action) {
      case 'read':
        // Read already, as for every button.
        break;
      case 'delete':
        await _act([row], MessageAction.delete, reopen: false);
      case 'archive':
        await _act([row], MessageAction.archive, reopen: false);
      case 'snooze':
        await _snooze(
          [row],
          until: snoozeTime(SnoozeChoice.tomorrow, widget.now()),
          reopen: false,
        );
      case 'reply':
        final body = await widget.source.body(row).catchError((_) => '');
        if (!mounted) return;
        if (text != null) {
          // As on Android, a reply from a notice doesn't quote.
          await _quickReply(row, body, text, quote: false);
        } else {
          await _openNotice(payload);
          if (mounted) _reply(row, body);
        }
    }
  }

  /// "Updated to 0.1.0 (612) · What's new", once after an update went in
  /// (`UpdatesToApprove` section 4).
  void _updated() {
    final updates = Updates.instance;
    final release = updates.updatedTo;
    if (!mounted || release == null || updates.announced) return;
    updates.announced = true;
    final l = AppLocalizations.of(context);
    _toast(
      l.updatedTo(shownVersion(release.version)),
      action: l.whatsNew,
      onAction: () => showWhatsNew(context, release: release),
    );
  }

  /// The unread count in the tray's tooltip and on the Linux launcher.
  void _shellUnread(int n) {
    if (widget.arrivals == null) return;
    Shell.unread(
      n,
      tooltip: AppLocalizations.of(context).trayTooltip(n),
    ).ignore();
  }

  /// The unread count on the app's icon, the taskbar or the title.
  void _badge(int unread) {
    final l = AppLocalizations.of(context);
    UnreadBadge.show(
      unread,
      title: l.badgeTitle(unread),
      label: l.badgeUnread(unread),
      color: PiumaTheme.of(context).accent,
    );
  }
}

/// "Your package arrives today · Corriere Rapido", "Due in 3 days · Enel":
/// a Vault notice's title, as the Android service writes it too.
String vaultNoticeTitle(AppLocalizations l, VaultNotice v) {
  final what = switch (v.dueIn) {
    null => l.vaultNoticeParcel,
    0 => l.vaultNoticeDueToday,
    1 => l.vaultNoticeDueTomorrow,
    final days => l.vaultNoticeDueIn(days),
  };
  return v.merchant.isEmpty ? what : '$what · ${safeBidi(v.merchant)}';
}

/// "Desk lamp · around 10:00", "€62.40 · Electricity bill".
String vaultNoticeDetail(AppLocalizations l, VaultNotice v, String locale) {
  final parts = v.dueIn == null
      ? [safeBidi(v.title), if (v.time.isNotEmpty) l.vaultNoticeAround(v.time)]
      : [
          if (v.amount case final cents?)
            NumberFormat.simpleCurrency(
              locale: locale,
              name: v.currency.isEmpty ? null : v.currency,
            ).format(cents / 100),
          safeBidi(v.title),
        ];
  return parts.where((p) => p.isNotEmpty).join(' · ');
}

/// "12 emails, 3 from people: Sara Conti, Luca Bianchi, Dad", under
/// "While you were away", as the Android service writes it too.
String awayNoticeDetail(AppLocalizations l, AwayNotice a) {
  final all = l.noticeAwayEmails(a.emails);
  if (a.people == 0) return all;
  final from = '$all, ${l.noticeAwayPeople(a.people)}';
  return a.names.isEmpty ? from : '$from: ${a.names.map(safeBidi).join(', ')}';
}
