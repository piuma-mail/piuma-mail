part of '../reader.dart';

/// Where a reply goes from, for the line under the reply box: an
/// address of the account other than its own, and the signature's name.
typedef ReplyFrom = ({String address, String? signature});

/// "Reply to Giulia…": a few words go out at once, with the usual Undo.
/// At the foot of `PhoneRead` on the phone; under the message on the
/// desktop, as in `Main`, where ⌘↩ (Ctrl ↩) sends. Over a machine's
/// address it says replies likely go unread, and still lets you reply.
class _QuickReply extends StatefulWidget {
  const _QuickReply({
    super.key,
    required this.to,
    required this.onSend,
    this.controller,
    this.onExpand,
    this.from,
    this.machine = false,
    this.phone = false,
    this.others = 0,
    this.all = false,
    this.onAll,
  });

  final String to;

  /// How many more people Reply all reaches: with some, a Reply all
  /// switch sits by the box, off at first; [all] once it is on.
  final int others;
  final bool all;
  final VoidCallback? onAll;
  final ValueChanged<String> onSend;
  final TextEditingController? controller;
  final VoidCallback? onExpand;
  final ReplyFrom? from;

  /// The sender looks like a machine (no-reply, notifications…).
  final bool machine;
  final bool phone;

  @override
  State<_QuickReply> createState() => _QuickReplyState();
}

class _QuickReplyState extends State<_QuickReply> {
  late final _ownText = TextEditingController();
  final _focus = FocusNode();

  TextEditingController get _text => widget.controller ?? _ownText;

  void _changed() {
    if (mounted) setState(() {});
  }

  @override
  void initState() {
    super.initState();
    _text.addListener(_changed);
    _focus.addListener(_changed);
  }

  @override
  void didUpdateWidget(_QuickReply old) {
    super.didUpdateWidget(old);
    if (old.controller != widget.controller) {
      (old.controller ?? _ownText).removeListener(_changed);
      _text.addListener(_changed);
    }
  }

  @override
  void dispose() {
    _text.removeListener(_changed);
    _focus.removeListener(_changed);
    _ownText.dispose();
    _focus.dispose();
    super.dispose();
  }

  void _send() {
    final text = _text.text.trim();
    if (text.isEmpty) {
      _focus.requestFocus();
      return;
    }
    _text.clear();
    _focus.unfocus();
    widget.onSend(text);
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final everyone = widget.all && widget.others > 0;
    final hint = l.quickReplyHint(
      bidiArg(
        context,
        everyone ? l.replyAllNames(widget.to, widget.others) : widget.to,
      ),
    );
    final from = widget.from;
    final fromLine = from == null ? null : _ReplyFromLine(from: from);
    // Reply all, one tap away and never the default (`ReplyMode.sender`).
    final allSwitch = widget.others > 0 && widget.onAll != null
        ? _Pill(label: l.actionReplyAll, on: widget.all, onTap: widget.onAll!)
        : null;
    final note = allSwitch == null
        ? fromLine
        : Row(
            children: [
              allSwitch,
              if (fromLine != null) ...[
                const SizedBox(width: PiumaSpace.s12),
                Expanded(child: fromLine),
              ],
            ],
          );
    final machine = widget.machine
        ? Text(
            l.senderReadsNoReplies,
            style: TextStyle(
              fontFamily: PiumaFonts.sans,
              fontSize: 12,
              height: 1.4,
              color: c.muted,
            ),
          )
        : null;
    if (!widget.phone) {
      final apple =
          defaultTargetPlatform == TargetPlatform.macOS ||
          defaultTargetPlatform == TargetPlatform.iOS;
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (machine != null)
            Padding(
              padding: const EdgeInsets.fromLTRB(4, 0, 4, 8),
              child: machine,
            ),
          Container(
            padding: const EdgeInsetsDirectional.fromSTEB(16, 6, 6, 6),
            decoration: BoxDecoration(
              color: c.bg,
              border: Border.all(color: c.line),
              borderRadius: BorderRadius.circular(PiumaRadius.card),
            ),
            child: Row(
              children: [
                Expanded(
                  child: CallbackShortcuts(
                    bindings: {
                      const SingleActivator(
                        LogicalKeyboardKey.enter,
                        meta: true,
                      ): _send,
                      const SingleActivator(
                        LogicalKeyboardKey.enter,
                        control: true,
                      ): _send,
                    },
                    child: TextField(
                      controller: _text,
                      focusNode: _focus,
                      minLines: 1,
                      maxLines: 6,
                      cursorColor: c.accent,
                      style: TextStyle(fontSize: 15, height: 1.4, color: c.fg),
                      decoration:
                          InputDecoration.collapsed(
                            hintText: hint,
                            hintStyle: TextStyle(fontSize: 15, color: c.muted),
                          ).copyWith(
                            contentPadding: const EdgeInsets.symmetric(
                              vertical: 8,
                            ),
                            isDense: true,
                          ),
                    ),
                  ),
                ),
                if (widget.onExpand != null &&
                    (_focus.hasFocus || _text.text.isNotEmpty)) ...[
                  const SizedBox(width: 4),
                  Tooltip(
                    message: l.actionReply,
                    child: PiumaPressable(
                      onTap: widget.onExpand,
                      semanticLabel: l.actionReply,
                      child: SizedBox.square(
                        dimension: 38,
                        child: Center(
                          child: PiumaIconView(
                            PiumaIcon.external,
                            size: 16,
                            color: c.muted,
                          ),
                        ),
                      ),
                    ),
                  ),
                ],
                const SizedBox(width: 8),
                ExcludeSemantics(
                  child: Text(
                    apple ? '⌘↩' : 'Ctrl ↩',
                    style: TextStyle(
                      fontFamily: PiumaFonts.mono,
                      fontSize: 12,
                      color: c.muted,
                    ),
                  ),
                ),
                const SizedBox(width: 8),
                PiumaPressable(
                  onTap: _send,
                  semanticLabel: l.sendReply,
                  child: Container(
                    width: 38,
                    height: 38,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: c.accent,
                      borderRadius: BorderRadius.circular(PiumaRadius.button),
                    ),
                    child: PiumaIconView(
                      PiumaIcon.send,
                      size: 17,
                      color: c.onAccent,
                    ),
                  ),
                ),
              ],
            ),
          ),
          if (note != null)
            Padding(
              padding: const EdgeInsets.fromLTRB(4, 8, 4, 0),
              child: note,
            ),
        ],
      );
    }
    return Container(
      padding: const EdgeInsets.fromLTRB(16, 10, 16, 12),
      decoration: BoxDecoration(
        color: c.surface,
        border: Border(top: BorderSide(color: c.line)),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (machine != null)
            Padding(
              padding: const EdgeInsets.fromLTRB(6, 0, 6, 8),
              child: machine,
            ),
          Container(
            padding: const EdgeInsetsDirectional.fromSTEB(14, 4, 4, 4),
            decoration: BoxDecoration(
              color: c.bg,
              borderRadius: BorderRadius.circular(22),
            ),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.end,
              children: [
                Expanded(
                  child: Padding(
                    padding: const EdgeInsets.symmetric(vertical: 9),
                    child: TextField(
                      controller: _text,
                      focusNode: _focus,
                      minLines: 1,
                      maxLines: 4,
                      textInputAction: TextInputAction.send,
                      onSubmitted: (_) => _send(),
                      cursorColor: c.accent,
                      style: TextStyle(
                        fontSize: PiumaFontSize.large,
                        height: 1.3,
                        color: c.fg,
                      ),
                      decoration: InputDecoration.collapsed(
                        hintText: hint,
                        hintStyle: TextStyle(
                          fontSize: PiumaFontSize.large,
                          color: c.muted,
                        ),
                      ),
                    ),
                  ),
                ),
                if (widget.onExpand != null) ...[
                  const SizedBox(width: 4),
                  PiumaPressable(
                    onTap: widget.onExpand,
                    semanticLabel: l.actionReply,
                    child: SizedBox.square(
                      dimension: 40,
                      child: Center(
                        child: PiumaIconView(
                          PiumaIcon.external,
                          size: 18,
                          color: c.muted,
                        ),
                      ),
                    ),
                  ),
                ],
                const SizedBox(width: 4),
                PiumaPressable(
                  onTap: _send,
                  semanticLabel: l.sendReply,
                  child: Container(
                    width: 40,
                    height: 40,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: c.accent,
                      shape: BoxShape.circle,
                    ),
                    child: PiumaIconView(
                      PiumaIcon.send,
                      size: 18,
                      color: c.onAccent,
                    ),
                  ),
                ),
              ],
            ),
          ),
          if (note != null)
            Padding(
              padding: const EdgeInsets.fromLTRB(6, 8, 6, 0),
              child: note,
            ),
        ],
      ),
    );
  }
}

/// "✓ Reply from fatture@studio.it · signature Work", as on
/// `GroupsSidebar`.
class _ReplyFromLine extends StatelessWidget {
  const _ReplyFromLine({required this.from});

  final ReplyFrom from;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final style = TextStyle(
      fontFamily: PiumaFonts.sans,
      fontSize: 12,
      height: 1.4,
      color: c.muted,
    );
    return Row(
      children: [
        PiumaIconView(PiumaIcon.check, size: 13, color: c.muted),
        const SizedBox(width: 6),
        Expanded(
          child: Text.rich(
            TextSpan(
              children: [
                TextSpan(text: '${l.replyFromLabel} '),
                TextSpan(
                  text: from.address,
                  style: TextStyle(color: c.fg, fontWeight: FontWeight.w500),
                ),
                if (from.signature case final name?)
                  TextSpan(
                    text: ' · ${l.replyFromSignature(bidiArg(context, name))}',
                  ),
              ],
            ),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: style,
          ),
        ),
      ],
    );
  }
}
