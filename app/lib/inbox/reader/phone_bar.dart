part of '../reader.dart';

/// The top of `PhoneRead`: "‹ Inbox", then Archive, Snooze and More
/// (Reply and Delete; Back to inbox in Snoozed).
class _PhoneBar extends StatelessWidget {
  const _PhoneBar({
    this.menu,
    this.onBack,
    this.onArchive,
    this.onDelete,
    this.onReply,
    this.onReplyAll,
    this.onForward,
    this.early = const [],
    this.late = const [],
    this.onMove,
    this.onLabel,
    this.onSnooze,
    this.onWake,
    this.onWriteAgain,
    this.onStopWaiting,
    this.onRemind,
    this.remindLabel = '',
    this.backLabel,
    this.onUnsubscribe,
    this.onPrint,
    this.onReportSpam,
    this.onNotSpam,
    this.onSide,
    this.sideLabel = '',
    this.onStar,
    this.starred = false,
    this.onCopy,
  });

  final VoidCallback? onPrint;
  final VoidCallback? onReportSpam;
  final VoidCallback? onNotSpam;

  /// Star, or Remove star once [starred], in More.
  final VoidCallback? onStar;
  final bool starred;

  /// "Copy to…", in More.
  final VoidCallback? onCopy;

  /// "Move to Notifications" or "Move to People", as [sideLabel].
  final VoidCallback? onSide;
  final String sideLabel;
  final VoidCallback? onSnooze;
  final VoidCallback? onWake;
  final VoidCallback? onWriteAgain;
  final VoidCallback? onStopWaiting;
  final VoidCallback? onRemind;
  final String remindLabel;

  final MenuController? menu;
  final String? backLabel;
  final VoidCallback? onUnsubscribe;

  final VoidCallback? onBack;
  final VoidCallback? onArchive;
  final VoidCallback? onDelete;
  final VoidCallback? onReply;
  final VoidCallback? onReplyAll;
  final VoidCallback? onForward;
  final List<_Extra> early;
  final List<_Extra> late;
  final VoidCallback? onMove;
  final VoidCallback? onLabel;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    Widget item(PiumaIcon icon, String label, VoidCallback? onPressed) =>
        MenuItemButton(
          onPressed: onPressed,
          style: ButtonStyle(
            minimumSize: const WidgetStatePropertyAll(Size(220, 48)),
            overlayColor: WidgetStatePropertyAll(c.chip),
            shape: WidgetStatePropertyAll(
              RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
            ),
          ),
          leadingIcon: PiumaIconView(icon, size: 18, color: c.fg),
          child: Text(
            label,
            style: TextStyle(fontSize: PiumaFontSize.large, color: c.fg),
          ),
        );
    return Padding(
      padding: const EdgeInsets.fromLTRB(8, 4, 8, 6),
      child: Row(
        children: [
          PiumaPressable(
            onTap: onBack,
            semanticLabel: backLabel ?? l.inbox,
            child: SizedBox(
              height: 44,
              child: Padding(
                padding: const EdgeInsetsDirectional.fromSTEB(4, 0, 10, 0),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    PiumaIconView(
                      PiumaIcon.chevronLeft,
                      size: 22,
                      color: c.accentText,
                    ),
                    const SizedBox(width: 2),
                    ExcludeSemantics(
                      child: Text(
                        backLabel ?? l.inbox,
                        style: TextStyle(
                          fontSize: PiumaFontSize.large,
                          color: c.accentText,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
          const Spacer(),
          if (onArchive != null)
            _PhoneIconButton(
              icon: PiumaIcon.archive,
              label: l.archive,
              onTap: onArchive,
            ),
          if (onSnooze != null)
            _PhoneIconButton(
              icon: PiumaIcon.clock,
              label: l.actionSnooze,
              onTap: onSnooze,
            ),
          MenuAnchor(
            controller: menu,
            alignmentOffset: const Offset(-184, 4),
            style: MenuStyle(
              backgroundColor: WidgetStatePropertyAll(c.surface),
              surfaceTintColor: const WidgetStatePropertyAll(
                Colors.transparent,
              ),
              elevation: const WidgetStatePropertyAll(0),
              padding: const WidgetStatePropertyAll(EdgeInsets.all(4)),
              shape: WidgetStatePropertyAll(
                RoundedRectangleBorder(
                  borderRadius: BorderRadius.circular(PiumaRadius.group),
                  side: BorderSide(color: c.line),
                ),
              ),
            ),
            menuChildren: [
              // In the spam folder it comes first (`ProtectionToApprove`).
              if (onNotSpam != null)
                item(PiumaIcon.inbox, l.notSpam, onNotSpam),
              if (onWake != null) item(PiumaIcon.inbox, l.wakeNow, onWake),
              if (onWriteAgain != null)
                item(PiumaIcon.reply, l.writeAgain, onWriteAgain),
              if (onRemind != null)
                item(PiumaIcon.hourglass, remindLabel, onRemind),
              if (onStopWaiting != null)
                item(PiumaIcon.hourglass, l.stopWaiting, onStopWaiting),
              if (onReply != null)
                item(PiumaIcon.reply, l.actionReply, onReply),
              if (onReplyAll != null)
                item(PiumaIcon.replyAll, l.actionReplyAll, onReplyAll),
              if (onForward != null)
                item(PiumaIcon.forward, l.actionForward, onForward),
              for (final x in early) item(x.icon, x.label, x.onTap),
              if (onStar != null)
                item(PiumaIcon.star, starred ? l.unstar : l.star, onStar),
              if (onMove != null) item(PiumaIcon.folder, l.moveTo, onMove),
              if (onCopy != null) item(PiumaIcon.copy, l.copyTo, onCopy),
              if (onLabel != null) item(PiumaIcon.tag, l.labelMenu, onLabel),
              if (onSide != null)
                item(
                  sideLabel == l.moveToPeople
                      ? PiumaIcon.people
                      : PiumaIcon.bell,
                  sideLabel,
                  onSide,
                ),
              if (onUnsubscribe != null)
                item(PiumaIcon.blocked, l.unsubscribe, onUnsubscribe),
              for (final x in late) item(x.icon, x.label, x.onTap),
              if (onPrint != null)
                item(PiumaIcon.printer, l.printOrSavePdf, onPrint),
              if (onReportSpam != null)
                item(PiumaIcon.blocked, l.reportSpam, onReportSpam),
              item(PiumaIcon.trash, l.actionDelete, onDelete),
            ],
            builder: (context, menu, _) => _PhoneIconButton(
              icon: PiumaIcon.more,
              label: l.moreActions,
              onTap: () => menu.isOpen ? menu.close() : menu.open(),
            ),
          ),
        ],
      ),
    );
  }
}

class _PhoneIconButton extends StatelessWidget {
  const _PhoneIconButton({required this.icon, required this.label, this.onTap});

  final PiumaIcon icon;
  final String label;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      child: SizedBox.square(
        dimension: 44,
        child: Center(child: PiumaIconView(icon, size: 20, color: c.fg)),
      ),
    );
  }
}
