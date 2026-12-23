part of '../reader.dart';

class _Initials extends StatelessWidget {
  const _Initials(
    this.name, {
    required this.size,
    this.fontSize = 14,
    this.mine = false,
    this.email = '',
    this.row,
    this.opened = false,
  });

  final String name;

  /// Whose picture replaces the letters once it is on the device.
  final String email;

  /// The message it stands beside, and whether it is the one being read
  /// (see [SenderPicture]).
  final MailRow? row;
  final bool opened;

  /// Your own message: "ME", as in `FeatureThread`.
  final bool mine;
  final double size;
  final double fontSize;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final letter = Container(
      width: size,
      height: size,
      decoration: BoxDecoration(color: c.chip, shape: BoxShape.circle),
      alignment: Alignment.center,
      child: Text(
        mine ? AppLocalizations.of(context).meInitials : initials(name),
        style: TextStyle(
          fontSize: fontSize,
          fontWeight: FontWeight.w600,
          color: c.fg,
        ),
      ),
    );
    if (mine || email.isEmpty) return letter;
    return SenderPicture(
      email: email,
      size: size,
      letter: letter,
      row: row,
      opened: opened,
    );
  }
}

class _SenderLine extends StatelessWidget {
  const _SenderLine({
    required this.row,
    required this.account,
    required this.when,
    this.envelope,
    this.line,
    this.name,
    this.avatar = 42,
    this.email = true,
    this.address = false,
    this.onSender,
  });

  final MailRow row;
  final MailAccount? account;

  /// The address under the name, in place of when: the phone's, for a
  /// sender who isn't who they say.
  final bool address;
  final String when;
  final double avatar;

  /// Who it went to, once known: the line under the name names them and
  /// opens into To and Cc ([line] words it).
  final MailEnvelope? envelope;
  final String Function(String who)? line;

  /// Opens the sender's card under the name, given where the name is.
  final ValueChanged<Rect>? onSender;

  /// The address after the name; the phone has no room for it.
  final bool email;

  /// Shown instead of the sender's name ("You").
  final String? name;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Row(
      children: [
        _avatar(context),
        const SizedBox(width: 12),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Flexible(child: _name(context)),
                  if (email && (row.fromName.isNotEmpty || name != null))
                    Flexible(
                      child: Text(
                        // An address reads left to right, kept apart from
                        // a name written the other way.
                        '  ${bidiArg(context, row.fromEmail)}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontSize: PiumaFontSize.medium,
                          height: 1.35,
                          color: c.muted,
                        ),
                      ),
                    ),
                ],
              ),
              if (envelope case final e? when !address && line != null)
                RecipientsLine(envelope: e, line: line!)
              else
                Text(
                  address ? safeBidi(row.fromEmail) : when,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(fontSize: 13, height: 1.35, color: c.muted),
                ),
            ],
          ),
        ),
        if (account != null) ...[
          const SizedBox(width: 12),
          _AccountChip(account!),
        ],
      ],
    );
  }
}

extension on _SenderLine {
  Widget _avatar(BuildContext context) {
    final face = _Initials(
      row.sender,
      size: avatar,
      email: row.fromEmail,
      row: row,
      // The message is open: its own logo may be looked up.
      opened: true,
      mine: name == AppLocalizations.of(context).youName,
    );
    final open = onSender;
    if (open == null) return face;
    return ExcludeSemantics(
      child: Builder(
        builder: (context) => PiumaPressable(
          onTap: () {
            final box = context.findRenderObject()! as RenderBox;
            open(box.localToGlobal(Offset.zero) & box.size);
          },
          child: face,
        ),
      ),
    );
  }

  Widget _name(BuildContext context) {
    final c = PiumaTheme.of(context);
    final text = BidiText(
      name ?? row.sender,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: TextStyle(
        fontSize: PiumaFontSize.medium,
        height: 1.35,
        fontWeight: FontWeight.w600,
        color: c.fg,
      ),
    );
    final open = onSender;
    if (open == null) return text;
    return Builder(
      builder: (context) => PiumaPressable(
        onTap: () {
          final box = context.findRenderObject()! as RenderBox;
          open(box.localToGlobal(Offset.zero) & box.size);
        },
        semanticLabel: AppLocalizations.of(context).senderCardLabel(row.sender),
        child: ExcludeSemantics(child: text),
      ),
    );
  }
}

/// The account's color and name, as in `Main`.
class _AccountChip extends StatelessWidget {
  const _AccountChip(this.account);
  final MailAccount account;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
      decoration: BoxDecoration(
        color: c.chip,
        borderRadius: BorderRadius.circular(999),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Container(
            width: 8,
            height: 8,
            decoration: BoxDecoration(
              color: account.color,
              shape: BoxShape.circle,
            ),
          ),
          const SizedBox(width: 6),
          Text(account.name, style: TextStyle(fontSize: 12, color: c.muted)),
        ],
      ),
    );
  }
}
