part of '../reader.dart';

/// Archive, Snooze, Move to, Delete and Print on the left, Reply, Forward
/// and More on the right, as in `Main`, `AccountFolders`,
/// `ForwardToApprove` and `RemindAwayPrintToApprove`; in Snoozed, Back to
/// inbox too.
class _Toolbar extends StatelessWidget {
  const _Toolbar({
    this.onBack,
    this.backLabel,
    this.onArchive,
    this.onDelete,
    this.onReply,
    this.onReplyAll,
    this.onForward,
    this.early = const [],
    this.late = const [],
    this.onMove,
    this.onSnooze,
    this.onWake,
    this.onWriteAgain,
    this.onStopWaiting,
    this.onRemind,
    this.remindLabel = '',
    this.remindOn = false,
    this.onPrint,
    this.printKeys = '',
    this.onSeen,
    this.unread = false,
    this.seenKeys = '',
    this.onLabel,
    this.onOriginal,
    this.onReportSpam,
    this.onNotSpam,
    this.onSide,
    this.sideLabel = '',
    this.onUnsubscribe,
    this.onStar,
    this.starred = false,
    this.onCopy,
  });

  /// More's "Move to Notifications" or "Move to People", as [sideLabel].
  final VoidCallback? onSide;
  final String sideLabel;

  /// More's "Unsubscribe", for mail whose list can be left.
  final VoidCallback? onUnsubscribe;

  /// More's "Star", "Remove star" once [starred]; its key is S.
  final VoidCallback? onStar;
  final bool starred;

  /// More's "Copy to…", the folders hanging under More.
  final ValueChanged<Rect>? onCopy;

  /// More's "Mark as unread", "Mark as read" once [unread], with
  /// [seenKeys].
  final VoidCallback? onSeen;
  final bool unread;
  final String seenKeys;

  /// More's "Label…": the labels under More.
  final ValueChanged<Rect>? onLabel;

  /// More's "Original layout", while the email has one and shows its
  /// reading view.
  final VoidCallback? onOriginal;

  /// More's "Report spam".
  final VoidCallback? onReportSpam;

  /// "Not spam", a button in the bar and in More, in the spam folder.
  final VoidCallback? onNotSpam;

  /// Opens "Remind me" under its chip, which says [remindLabel], on the
  /// soft accent once [remindOn].
  final ValueChanged<Rect>? onRemind;
  final String remindLabel;
  final bool remindOn;

  /// Print, or save as PDF; its tooltip shows [printKeys].
  final VoidCallback? onPrint;
  final String printKeys;

  /// Opens "Snooze until…" under its button.
  final ValueChanged<Rect>? onSnooze;
  final VoidCallback? onWake;
  final VoidCallback? onWriteAgain;
  final VoidCallback? onStopWaiting;

  /// In a narrow window the message covers the list: "‹ Inbox" goes back.
  final VoidCallback? onBack;

  /// Where Back goes, when not the inbox: "‹ Vault".
  final String? backLabel;
  final VoidCallback? onArchive;
  final VoidCallback? onDelete;
  final VoidCallback? onReply;
  final VoidCallback? onForward;

  /// Reply all: a button after Reply when there is room, else in More.
  final VoidCallback? onReplyAll;

  /// More's other ways to send the message on ([early]: Reply to list,
  /// Forward as attachment, Redirect, Edit as new) and the rest ([late]:
  /// Mute, View source, Save as .eml).
  final List<_Extra> early;
  final List<_Extra> late;

  /// Opens "Move to…" under its button.
  final ValueChanged<Rect>? onMove;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final base = DefaultTextStyle.of(context).style;
    final scaler = MediaQuery.textScalerOf(context);
    double text(String s, double size, [FontWeight w = FontWeight.w400]) {
      final p = TextPainter(
        text: TextSpan(
          text: s,
          style: base.copyWith(fontSize: size, fontWeight: w),
        ),
        textDirection: Directionality.of(context),
        textScaler: scaler,
        maxLines: 1,
      )..layout();
      final width = p.width;
      p.dispose();
      return width;
    }

    // What the bar needs in any case: its padding, the icon buttons, the
    // words of the buttons on the right, More, and a little air for
    // rounding.
    var need = 48.0 + 44 + 8;
    if (onBack != null) {
      need += 34 + text(backLabel ?? l.inbox, 15) + 8;
    }
    need += 44.0 * [onArchive, onWake, onSnooze, onMove].nonNulls.length + 40;
    if (onReply != null) need += 54 + text(l.actionReply, 15, FontWeight.w500);
    if (onNotSpam != null) need += 36 + text(l.notSpam, 15, FontWeight.w500);
    // Waiting's Remind me chip and Write again, which go into More after
    // Forward and Stop waiting, Remind me first.
    final remindRoom = onRemind != null
        ? 8 + 31 + text(remindLabel, 14, FontWeight.w500) + 12
        : 0.0;
    final againRoom = onWriteAgain != null
        ? 8 + 28 + text(l.writeAgain, 15, FontWeight.w600)
        : 0.0;
    // What can move into More when there is no room for it.
    final rest =
        (onForward != null
            ? 62 + text(l.actionForward, 15, FontWeight.w500)
            : 0) +
        (onReplyAll != null
            ? 62 + text(l.actionReplyAll, 15, FontWeight.w500)
            : 0) +
        (onStopWaiting != null
            ? 28 + text(l.stopWaiting, 15, FontWeight.w500)
            : 0);
    const printRoom = 44.0;
    final keysRoom = onReplyAll != null ? 48.0 : 32.0;
    return LayoutBuilder(
      builder: (context, box) {
        final room = box.maxWidth;
        // As the bar gets shorter, Print moves into More first (it also
        // waits for 560 points), then Forward and Stop waiting, as on the
        // phone, then Remind me and then Write again; Reply's and
        // Forward's keys show from 640 when there is room for them too.
        final again = need + againRoom <= room;
        final remind = need + againRoom + remindRoom <= room;
        final all = need + againRoom + remindRoom + rest;
        final forward = all <= room;
        final print = forward && room >= 560 && all + printRoom <= room;
        final keys =
            forward &&
            room >= 640 &&
            all + (print ? printRoom : 0) + keysRoom <= room;
        return _bar(
          context,
          c,
          l,
          keys: keys,
          print: print,
          forward: forward,
          remind: remind,
          again: again,
        );
      },
    );
  }

  /// [keys]: the window is wide enough for Reply's and Forward's keys;
  /// [print], for the Print button; [forward], for the Forward button;
  /// [remind], for the Remind me chip; [again], for Write again.
  Widget _bar(
    BuildContext context,
    PiumaColors c,
    AppLocalizations l, {
    required bool keys,
    required bool print,
    required bool forward,
    required bool remind,
    required bool again,
  }) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 24, vertical: 14),
      decoration: BoxDecoration(
        border: Border(bottom: BorderSide(color: c.line)),
      ),
      child: Row(
        children: [
          if (onBack != null) ...[
            PiumaPressable(
              onTap: onBack,
              semanticLabel: backLabel ?? l.inbox,
              child: SizedBox(
                height: 40,
                child: Padding(
                  padding: const EdgeInsetsDirectional.fromSTEB(2, 0, 10, 0),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      PiumaIconView(
                        PiumaIcon.chevronLeft,
                        size: 18,
                        color: c.accentText,
                      ),
                      const SizedBox(width: 4),
                      ExcludeSemantics(
                        child: Text(
                          backLabel ?? l.inbox,
                          style: TextStyle(fontSize: 15, color: c.accentText),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
            const SizedBox(width: 8),
          ],
          // A folder hides what makes no sense there (Archive in Archive,
          // Reply in Sent) instead of showing a dead button.
          if (onArchive != null) ...[
            _ToolButton(
              icon: PiumaIcon.archive,
              label: l.archive,
              onTap: onArchive,
            ),
            const SizedBox(width: 4),
          ],
          if (onWake != null) ...[
            _ToolButton(icon: PiumaIcon.inbox, label: l.wakeNow, onTap: onWake),
            const SizedBox(width: 4),
          ],
          if (onSnooze case final snooze?) ...[
            Builder(
              builder: (button) => _ToolButton(
                icon: PiumaIcon.clock,
                label: l.actionSnooze,
                onTap: () {
                  final box = button.findRenderObject()! as RenderBox;
                  snooze(box.localToGlobal(Offset.zero) & box.size);
                },
              ),
            ),
            const SizedBox(width: 4),
          ],
          if (onMove case final move?) ...[
            Builder(
              builder: (button) => _ToolButton(
                icon: PiumaIcon.folder,
                label: l.moveTo,
                onTap: () {
                  final box = button.findRenderObject()! as RenderBox;
                  move(box.localToGlobal(Offset.zero) & box.size);
                },
              ),
            ),
            const SizedBox(width: 4),
          ],
          _ToolButton(
            icon: PiumaIcon.trash,
            label: l.actionDelete,
            onTap: onDelete,
          ),
          if (onPrint != null && print) ...[
            const SizedBox(width: 4),
            _ToolButton(
              icon: PiumaIcon.printer,
              label: l.printEmail,
              tooltip: l.printTooltip(printKeys),
              onTap: onPrint,
            ),
          ],
          const Spacer(),
          if (onNotSpam case final notSpam?) ...[
            _WaitingButton(label: l.notSpam, onTap: notSpam),
            const SizedBox(width: 8),
          ],
          if (onStopWaiting case final stop? when forward)
            _WaitingButton(label: l.stopWaiting, onTap: stop),
          if (onRemind case final onTap? when remind) ...[
            if (onStopWaiting != null && forward) const SizedBox(width: 8),
            RemindChip(
              label: remindLabel,
              on: remindOn,
              onTap: onTap,
              height: 38,
              fontSize: PiumaFontSize.medium,
            ),
          ],
          if (onWriteAgain case final onTap? when again) ...[
            if ((onStopWaiting != null && forward) ||
                (onRemind != null && remind))
              const SizedBox(width: 8),
            _WaitingButton(label: l.writeAgain, onTap: onTap, primary: true),
          ],
          if (onReply != null)
            _KeyButton(
              icon: PiumaIcon.reply,
              label: l.actionReply,
              keyLabel: keys ? 'R' : null,
              onTap: onReply!,
            ),
          if (onReplyAll != null && forward) ...[
            const SizedBox(width: 8),
            _KeyButton(
              icon: PiumaIcon.replyAll,
              label: l.actionReplyAll,
              keyLabel: keys ? 'A' : null,
              onTap: onReplyAll!,
            ),
          ],
          if (onForward != null && forward) ...[
            const SizedBox(width: 8),
            _KeyButton(
              icon: PiumaIcon.forward,
              label: l.actionForward,
              keyLabel: keys ? 'F' : null,
              onTap: onForward!,
            ),
          ],
          if (_items(
                l,
                print: print,
                forward: forward,
                remind: remind,
                again: again,
              )
              case final items when items.isNotEmpty) ...[
            const SizedBox(width: 4),
            Builder(
              builder: (button) => _ToolButton(
                icon: PiumaIcon.more,
                label: l.moreActions,
                onTap: () => _more(button, items),
              ),
            ),
          ],
        ],
      ),
    );
  }

  /// What More holds here, as on `RemindAwayPrintToApprove`: what doesn't
  /// apply is left out, and Print, Forward and Stop waiting come in when
  /// the bar has no room for their buttons, and so do Remind me and Write
  /// again in a narrow Waiting reader.
  List<_MoreItem> _items(
    AppLocalizations l, {
    required bool print,
    required bool forward,
    required bool remind,
    required bool again,
  }) => [
    if (onWriteAgain case final w? when !again)
      _MoreItem(l.writeAgain, null, w),
    if (onRemind case final r? when !remind)
      _MoreItem(remindLabel, null, null, onAt: r),
    if (onReplyAll case final a? when !forward)
      _MoreItem(l.actionReplyAll, 'A', a),
    if (onForward case final f? when !forward)
      _MoreItem(l.actionForward, 'F', f),
    for (final x in early) _MoreItem(x.label, null, x.onTap),
    if (onStopWaiting case final stop? when !forward)
      _MoreItem(l.stopWaiting, null, stop),
    if (onSeen case final seen?)
      _MoreItem(unread ? l.markRead : l.markUnread, seenKeys, seen),
    if (onStar case final star?)
      _MoreItem(starred ? l.unstar : l.star, 'S', star),
    if (onLabel case final label?)
      _MoreItem(l.labelMenu, 'L', null, onAt: label),
    if (onCopy case final copy?) _MoreItem(l.copyTo, null, null, onAt: copy),
    if (onSide case final side?) _MoreItem(sideLabel, null, side),
    if (onUnsubscribe case final leave?) _MoreItem(l.unsubscribe, null, leave),
    if (onOriginal case final original?)
      _MoreItem(l.originalLayout, null, original),
    for (final x in late) _MoreItem(x.label, null, x.onTap),
    if (onPrint case final p? when !print)
      _MoreItem(l.printEmail, printKeys.replaceAll('+', ' '), p),
    if (onReportSpam case final spam?) _MoreItem(l.reportSpam, null, spam),
    if (onNotSpam case final notSpam?) _MoreItem(l.notSpam, null, notSpam),
  ];

  /// More's menu, grown out of its button and lined up with its right
  /// edge; what was picked runs once it has closed.
  Future<void> _more(BuildContext button, List<_MoreItem> items) async {
    final l = AppLocalizations.of(button);
    final box = button.findRenderObject()! as RenderBox;
    final at = box.localToGlobal(Offset.zero) & box.size;
    final picked = await showPiumaPopover<_MoreItem>(
      button,
      label: l.moreActions,
      anchor: at,
      width: _MoreMenu.width,
      grow: true,
      end: true,
      builder: (menu) => _MoreMenu(
        items: items,
        onPick: (item) => Navigator.of(menu).pop(item),
      ),
    );
    if (picked == null) return;
    if (picked.onAt case final onAt?) {
      onAt(at);
    } else {
      picked.onTap?.call();
    }
  }
}

/// An action of More beyond those each bar knows: its words, its icon in
/// the phone's and tablet's menus, and what it does.
class _Extra {
  const _Extra(this.label, this.icon, this.onTap);

  final String label;
  final PiumaIcon icon;
  final VoidCallback onTap;
}

/// One line of the desktop's More: its words, its key in mono when it has
/// one, and what it does ([onAt]: Label… and Remind me, whose choices
/// hang under More).
class _MoreItem {
  const _MoreItem(this.text, this.keys, this.onTap, {this.onAt});

  final String text;
  final String? keys;
  final VoidCallback? onTap;
  final ValueChanged<Rect>? onAt;
}

/// The desktop reader's More, with the rows of the app's other desktop
/// menus (Remind me's): 34 high, the key in mono on the right. The rows
/// come in one after the other.
class _MoreMenu extends StatelessWidget {
  const _MoreMenu({required this.items, required this.onPick});

  static const width = 260.0;

  final List<_MoreItem> items;
  final ValueChanged<_MoreItem> onPick;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final (i, item) in items.indexed)
          PiumaEnter(
            index: i,
            child: PiumaPressable(
              onTap: () => onPick(item),
              semanticLabel: item.text,
              child: ExcludeSemantics(
                child: Container(
                  height: 34,
                  padding: const EdgeInsets.symmetric(horizontal: 10),
                  child: Row(
                    children: [
                      Expanded(
                        child: Text(
                          item.text,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(fontSize: 13, color: c.fg),
                        ),
                      ),
                      if (item.keys case final keys?) ...[
                        const SizedBox(width: PiumaSpace.s12),
                        Text(
                          keys,
                          style: PiumaType.mono.copyWith(
                            fontSize: 12,
                            color: c.muted,
                          ),
                        ),
                      ],
                    ],
                  ),
                ),
              ),
            ),
          ),
      ],
    );
  }
}
