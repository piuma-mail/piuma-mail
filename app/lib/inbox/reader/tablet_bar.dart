part of '../reader.dart';

/// `TabletPortrait`: the top of the message's panel, with Close and the
/// grabber.
class _PanelTop extends StatelessWidget {
  const _PanelTop({required this.onClose});

  final VoidCallback onClose;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
      child: Row(
        children: [
          PiumaPressable(
            onTap: onClose,
            semanticLabel: l.close,
            child: SizedBox.square(
              dimension: 44,
              child: Center(
                child: PiumaIconView(PiumaIcon.close, size: 18, color: c.muted),
              ),
            ),
          ),
          Expanded(
            child: Center(
              child: Container(
                width: 40,
                height: 5,
                decoration: BoxDecoration(
                  color: c.line,
                  borderRadius: BorderRadius.circular(PiumaRadius.pill),
                ),
              ),
            ),
          ),
          const SizedBox(width: 44),
        ],
      ),
    );
  }
}

/// `Tablet`: Reply, Archive and Snooze in a pill floating over the foot
/// of the message, and More with the rest, as the phone's More has them.
class _TabletBar extends StatelessWidget {
  const _TabletBar({
    this.onReply,
    this.onReplyAll,
    this.early = const [],
    this.late = const [],
    this.onArchive,
    this.onSnooze,
    this.onWake,
    this.onWriteAgain,
    this.onStopWaiting,
    this.onRemind,
    this.remindLabel = '',
    this.onForward,
    this.onMove,
    this.onLabel,
    this.onPrint,
    this.onReportSpam,
    this.onNotSpam,
    this.onSide,
    this.sideLabel = '',
    this.onUnsubscribe,
    this.onDelete,
    this.onStar,
    this.starred = false,
    this.onCopy,
  });

  /// Star, or Remove star once [starred], in More.
  final VoidCallback? onStar;
  final bool starred;

  /// "Copy to…", in More.
  final VoidCallback? onCopy;

  /// "Move to Notifications" or "Move to People", as [sideLabel].
  final VoidCallback? onSide;
  final String sideLabel;

  final VoidCallback? onRemind;
  final String remindLabel;

  final VoidCallback? onPrint;
  final VoidCallback? onReportSpam;
  final VoidCallback? onNotSpam;
  final VoidCallback? onReply;
  final VoidCallback? onReplyAll;
  final List<_Extra> early;
  final List<_Extra> late;
  final VoidCallback? onArchive;
  final VoidCallback? onSnooze;
  final VoidCallback? onWake;
  final VoidCallback? onWriteAgain;
  final VoidCallback? onStopWaiting;
  final VoidCallback? onForward;
  final VoidCallback? onMove;
  final VoidCallback? onLabel;
  final VoidCallback? onDelete;

  /// "Unsubscribe", for mail whose list can be left.
  final VoidCallback? onUnsubscribe;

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
    // Reply leads, filled; in Waiting, Write again takes its place.
    final (lead, leadLabel, leadIcon) = onWriteAgain != null
        ? (onWriteAgain, l.writeAgain, PiumaIcon.reply)
        : (onReply, l.actionReply, PiumaIcon.reply);
    return Container(
      padding: const EdgeInsets.all(5),
      decoration: BoxDecoration(
        color: c.surface,
        border: Border.all(color: c.line),
        borderRadius: BorderRadius.circular(PiumaRadius.pill),
        boxShadow: [
          BoxShadow(
            color: c.shadow,
            offset: const Offset(0, 12),
            blurRadius: 32,
            spreadRadius: -12,
          ),
        ],
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (lead != null)
            _TabletBarButton(
              icon: leadIcon,
              label: leadLabel,
              onTap: lead,
              filled: true,
            ),
          if (onArchive != null)
            _TabletBarButton(
              icon: PiumaIcon.archive,
              label: l.archive,
              onTap: onArchive,
            ),
          if (onWake != null)
            _TabletBarButton(
              icon: PiumaIcon.inbox,
              label: l.wakeNow,
              onTap: onWake,
            )
          else if (onSnooze != null)
            _TabletBarButton(
              icon: PiumaIcon.clock,
              label: l.actionSnooze,
              onTap: onSnooze,
            ),
          MenuAnchor(
            alignmentOffset: const Offset(-176, -8),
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
              if (onNotSpam != null)
                item(PiumaIcon.inbox, l.notSpam, onNotSpam),
              if (onRemind != null)
                item(PiumaIcon.hourglass, remindLabel, onRemind),
              if (onStopWaiting != null)
                item(PiumaIcon.hourglass, l.stopWaiting, onStopWaiting),
              if (onWriteAgain != null && onReply != null)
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
            builder: (context, menu, _) => PiumaPressable(
              onTap: () => menu.isOpen ? menu.close() : menu.open(),
              semanticLabel: l.moreActions,
              child: SizedBox.square(
                dimension: 46,
                child: Center(
                  child: PiumaIconView(PiumaIcon.more, size: 18, color: c.fg),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _TabletBarButton extends StatelessWidget {
  const _TabletBarButton({
    required this.icon,
    required this.label,
    this.onTap,
    this.filled = false,
  });

  final PiumaIcon icon;
  final String label;
  final VoidCallback? onTap;
  final bool filled;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final ink = filled ? c.onAccent : c.fg;
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      child: Container(
        height: 46,
        padding: EdgeInsets.symmetric(horizontal: filled ? 20 : 18),
        decoration: BoxDecoration(
          color: filled ? c.accent : null,
          borderRadius: BorderRadius.circular(PiumaRadius.pill),
        ),
        child: ExcludeSemantics(
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              PiumaIconView(icon, size: 17, color: ink),
              const SizedBox(width: 8),
              Text(
                label,
                style: TextStyle(
                  fontSize: 15,
                  fontWeight: filled ? FontWeight.w600 : FontWeight.w500,
                  color: ink,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
