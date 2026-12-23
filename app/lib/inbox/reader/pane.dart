part of '../reader.dart';

/// Right pane: the message being read, made safe by the engine, or its
/// whole conversation as in `FeatureThread`. Remote images wait for
/// consent unless the sender is trusted.
class Reader extends StatefulWidget {
  const Reader({
    super.key,
    required this.source,
    required this.row,
    required this.now,
    this.onArchive,
    this.onDelete,
    this.onReply,
    this.onReplyAll,
    this.onReplyList,
    this.onForward,
    this.onForwardAttachment,
    this.onEditAsNew,
    this.onRedirect,
    this.onViewSource,
    this.onSaveEml,
    this.onMute,
    this.zoom = 1,
    this.onTextSize,
    this.onMove,
    this.onLabel,
    this.onSnooze,
    this.onWake,
    this.onWriteAgain,
    this.onStopWaiting,
    this.onRemind,
    this.phone = false,
    this.tablet = false,
    this.onBack,
    this.onQuickReply,
    this.replyFrom,
    this.moreMenu,
    this.backLabel,
    this.onUnsubscribe,
    this.onSender,
    this.onSeen,
    this.onReportSpam,
    this.onNotSpam,
    this.onSide,
    this.onStar,
    this.onCopy,
    this.printer = printEmail,
  });

  /// Star, or Remove star once starred: a button in the desktop's bar,
  /// and in the phone's and tablet's More.
  final void Function(MailRow row, bool starred)? onStar;

  /// "Copy to…" in the More menus, with where More is on the desktop.
  final void Function(MailRow row, Rect? anchor)? onCopy;

  /// "Mark as unread" (or read) in the desktop's More menu, and ⇧⌘U
  /// (Ctrl Shift U off Apple) while the message is shown.
  final void Function(MailRow row, bool seen)? onSeen;

  /// "Report spam" in More: null where the account has no spam folder,
  /// or the message is already there.
  final ValueChanged<MailRow>? onReportSpam;

  /// "Not spam" in the spam folder, in its place (`ProtectionToApprove`):
  /// a button in the desktop's bar, and in More.
  final ValueChanged<MailRow>? onNotSpam;

  /// "Move to Notifications" (or People) in the More menus: the sender's
  /// inbox mail to the other side from now on. Null outside the inbox.
  final ValueChanged<MailRow>? onSide;

  /// Print, or save as PDF: the system's print window, by default.
  final PrintHook printer;

  /// What "‹ Inbox" says on the phone, when it goes back elsewhere.
  final String? backLabel;

  /// Unsubscribe, in More, for mail whose list can be left.
  final ValueChanged<MailRow>? onUnsubscribe;

  /// The sender's name was tapped: their card, under [anchor].
  final void Function(MailRow row, Rect anchor)? onSender;

  /// The phone's More menu, so system Back can close it before the
  /// message.
  final MenuController? moreMenu;

  final MailSource source;
  final MailRow? row;
  final DateTime Function() now;
  final ValueChanged<MailRow>? onArchive;
  final ValueChanged<MailRow>? onDelete;

  /// "Move to…", with where its button is (null on the phone, where the
  /// folders come up in a sheet).
  final void Function(MailRow row, Rect? anchor)? onMove;

  /// "Label…" in the More menus: the labels, with where More is on the
  /// desktop (null on the phone and tablet, where they come up in a sheet
  /// or a dialog).
  final void Function(MailRow row, Rect? anchor)? onLabel;

  /// "Snooze until…", with where its button is (null on the phone).
  final void Function(MailRow row, Rect? anchor)? onSnooze;

  /// Brings a snoozed message back to the inbox now.
  final ValueChanged<MailRow>? onWake;

  /// In Waiting (`WaitingToApprove`): a reply to your own email, with its
  /// text once loaded, and taking it out of Waiting.
  final void Function(MailRow row, String body)? onWriteAgain;
  final ValueChanged<MailRow>? onStopWaiting;

  /// "Remind me if nobody replies", next to Write again: its choices
  /// under the chip (null on the phone, where they come up in a sheet).
  final void Function(MailRow row, Rect? anchor)? onRemind;

  /// Called with the message, its text once loaded, and any words
  /// already typed in the quick reply box.
  final void Function(MailRow row, String body, [String text])? onReply;

  /// Forward, as on `ForwardToApprove`: next to Reply on the desktop, in
  /// More on the phone.
  final ValueChanged<MailRow>? onForward;

  /// Reply all, as [onReply]: next to Reply on the desktop (key A), after
  /// Reply in the phone's and tablet's More. Shown only when it writes to
  /// more people than Reply. Reply stays the default.
  final void Function(MailRow row, String body, [String text])? onReplyAll;

  /// Reply to list, in More, for mail from a list that takes posts.
  final void Function(MailRow row, String body, [String text])? onReplyList;

  /// More's Forward as attachment, Edit as new, Redirect, View source and
  /// Save as .eml.
  final ValueChanged<MailRow>? onForwardAttachment;
  final ValueChanged<MailRow>? onEditAsNew;
  final ValueChanged<MailRow>? onRedirect;
  final ValueChanged<MailRow>? onViewSource;
  final ValueChanged<MailRow>? onSaveEml;

  /// More's Mute conversation, or Unmute once muted; [onMute] gets what it
  /// should become and calls back once done, so More says the other.
  final void Function(MailRow row, bool muted, VoidCallback done)? onMute;

  /// The message's text size, from Ctrl/⌘ + and − and Text size: 1 as
  /// the app sets it.
  final double zoom;

  /// More's Text size, on the phone and the computer alike.
  final VoidCallback? onTextSize;

  /// The `PhoneRead` layout: "‹ Inbox" with Archive and More on top, and
  /// the quick reply bar at the foot.
  final bool phone;

  /// The `Tablet` layout: no toolbar on top, and Reply, Archive, Snooze
  /// and More in a bar floating over the foot of the message.
  final bool tablet;
  final VoidCallback? onBack;

  /// Sends [text] as a reply to the message, whose text is [body]; to
  /// everyone it went to with [all] (the box's Reply all, off by default).
  /// [envelope] is who it went to, as the reader has it (null when the
  /// engine couldn't say).
  final void Function(
    MailRow row,
    String body,
    String text,
    bool all,
    MailEnvelope? envelope,
  )?
  onQuickReply;

  /// Where a reply to the message goes from, when that is one of the
  /// account's other addresses, and the signature it takes: the line
  /// under the reply box, as on `GroupsSidebar`.
  final ReplyFrom? Function(MailRow row)? replyFrom;

  @override
  State<Reader> createState() => _ReaderState();
}
