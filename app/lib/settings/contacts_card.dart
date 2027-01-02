import 'dart:async';

import 'package:flutter/material.dart';
import 'package:intl/intl.dart';

import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';
import '../inbox/civil_date.dart';
import '../l10n/app_localizations.dart';
import '../mail/mail_source.dart';
import '../widgets/bidi.dart';
import '../widgets/button.dart';
import '../widgets/dialog.dart';
import '../widgets/switch.dart';
import 'day_text.dart';
import 'saving.dart';

/// An account's Contacts card (`ContactsAccountToApprove`,
/// `ContactsStatesToApprove`): its address book, found with the account's
/// sign-in and on from the start, the count and when it last synced, or
/// a field for the address when none was found. On the phone the address
/// is typed in a sheet. Google accounts read Google's own server, once
/// the person gave their OK on Google's page ("Allow in the browser",
/// states 5 and 6); nothing is ever typed for them. Shows nothing for
/// Microsoft accounts, which come in a later version.
class ContactsCard extends StatefulWidget {
  const ContactsCard({
    super.key,
    required this.source,
    required this.account,
    this.phone = false,
    this.now = DateTime.now,
    this.poll = const Duration(milliseconds: 500),
  });

  final MailSource source;
  final MailAccount account;
  final bool phone;
  final DateTime Function() now;

  /// How often the card asks how far looking or syncing got.
  final Duration poll;

  @override
  State<ContactsCard> createState() => _ContactsCardState();
}

class _ContactsCardState extends State<ContactsCard> {
  ContactsStatus? _status;
  Timer? _poll;

  /// The address form is open on a card that has an address book
  /// ("Change address", desktop).
  bool _changing = false;

  /// The address form is open on a Gmail app-password card ("Enter its
  /// address", desktop) for users connecting a separate non-Google CardDAV
  /// server.
  bool _enteringManual = false;

  /// Google's page is open in the browser, waiting for the person's OK.
  bool _allowing = false;

  int get _id => widget.account.id;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _poll?.cancel();
    // Google's page still waiting: the sign-in it started goes too.
    if (_allowing) widget.source.cancelOAuth();
    super.dispose();
  }

  Future<void> _load() async {
    final s = await _safe(() => widget.source.contactsStatus(_id));
    if (!mounted || s == null) return;
    if (s.state != ContactsState.unknown) {
      _show(s);
      return;
    }
    // First time shown: look for it now, the card saying so.
    await _look(s, () => widget.source.lookForContacts(_id));
  }

  /// Looks for the address book with `ask`, the card saying so. When
  /// looking couldn't even start (the account's password unreadable,
  /// say), not a spinner for ever: the address can be typed instead.
  /// Answers as [_run].
  Future<bool> _look(
    ContactsStatus s,
    Future<ContactsStatus> Function() ask, {
    bool back = false,
  }) async {
    var failed = false;
    final last = await _run(s.copyWith(state: ContactsState.looking), () async {
      try {
        return await ask();
      } catch (_) {
        failed = true;
        rethrow;
      }
    }, back: back);
    final now = _status;
    if (!mounted || !last || now == null) return last;
    if (now.state == ContactsState.unknown ||
        (failed && now.state == ContactsState.looking)) {
      _show(now.copyWith(state: ContactsState.notFound));
    }
    return last;
  }

  Future<ContactsStatus?> _safe(Future<ContactsStatus> Function() ask) async {
    try {
      return await ask();
    } catch (_) {
      // The card keeps what it shows.
      return null;
    }
  }

  void _show(ContactsStatus s) {
    setState(() => _status = s);
    if (s.busy) {
      _poll ??= Timer.periodic(widget.poll, (_) => _refresh());
    } else {
      _poll?.cancel();
      _poll = null;
    }
  }

  Future<void> _refresh() async {
    final s = await _safe(() => widget.source.contactsStatus(_id));
    if (!mounted || s == null) return;
    // While a request of the card's own is on its way, the engine may not
    // have started yet: keep showing it busy.
    if (_waiting.isNotEmpty && !s.busy) return;
    _show(s);
  }

  /// Requests of the card's own are numbered. These are still on their way.
  final _waiting = <int>{};
  int _asked = 0;

  /// The latest request that was carried out.
  int _done = 0;

  /// What the engine had before the requests on their way.
  ContactsStatus? _before;

  /// Shows [showing] until `ask` answers. When it fails the card says what
  /// the engine has; if that can't be read either, with [back], what it had
  /// before. An answer never takes the place of a later request's.
  ///
  /// Answers whether this was the last request, the one the card shows.
  Future<bool> _run(
    ContactsStatus showing,
    Future<ContactsStatus> Function() ask, {
    bool back = false,
  }) async {
    final turn = ++_asked;
    if (_waiting.isEmpty) _before = _status;
    _show(showing);
    _waiting.add(turn);
    final s = await _safe(ask);
    _waiting.remove(turn);
    if (s != null && turn > _done) {
      _done = turn;
      _before = s;
      // Also when it ends after a later one had already failed.
      if (mounted && !_waiting.any((t) => t > turn)) _show(s);
    }
    if (s != null || !mounted || turn != _asked) return turn == _asked;
    final now = await _safe(() => widget.source.contactsStatus(_id));
    if (!mounted || turn != _asked) return turn == _asked;
    // An earlier one may have been carried out meanwhile.
    _show(now ?? (back ? _before : null) ?? showing);
    return true;
  }

  /// The switch: when it can't be saved it goes back, and says so.
  Future<void> _turn(bool on) async {
    final s = _status;
    if (s == null) return;
    _changing = false;
    final messenger = ScaffoldMessenger.maybeOf(context);
    final text = AppLocalizations.of(context).settingNotSaved;
    var failed = false;
    Future<ContactsStatus> ask() async {
      try {
        return await widget.source.setContactsOn(_id, on);
      } catch (_) {
        failed = true;
        rethrow;
      }
    }

    final bool last;
    if (on) {
      last = await _look(s, ask, back: true);
    } else {
      last = await _run(
        // As the engine will say: an account that reads its provider's
        // server still names it.
        ContactsStatus(
          state: ContactsState.off,
          domain: s.domain,
          provider: s.provider,
          server: s.provider.isEmpty ? '' : s.server,
          via: s.provider.isEmpty ? ContactsVia.account : s.via,
        ),
        ask,
        back: true,
      );
    }
    // Under a later turn of the switch, nothing goes back.
    if (!failed || !last) return;
    // Turned on but nothing found, say, is not a change that was lost.
    final off = _status?.state == ContactsState.off;
    if (!mounted || off == on) settingsNotice(messenger, text);
  }

  void _sync() {
    final s = _status;
    if (s == null) return;
    _run(
      ContactsStatus(
        state: ContactsState.syncing,
        count: s.count,
        syncedAt: s.syncedAt,
        server: s.server,
        domain: s.domain,
        via: s.via,
        username: s.username,
        provider: s.provider,
      ),
      () => widget.source.syncContacts(_id),
    );
  }

  /// "Allow in the browser", "Try again" (states 5 and 6): Google's page
  /// asks for the person's OK; the card then says what they chose. A
  /// sign-in cancelled or refused leaves the card as it was.
  Future<void> _allow() async {
    if (_allowing) return;
    setState(() => _allowing = true);
    final s = await _safe(() => widget.source.allowContacts(_id));
    if (!mounted) return;
    setState(() => _allowing = false);
    if (s != null) _show(s);
  }

  Future<void> _connected(ContactsStatus s) async {
    if (!mounted) return;
    _changing = false;
    _enteringManual = false;
    _show(s);
  }

  Future<void> _openSheet() async {
    final l = AppLocalizations.of(context);
    final s = await showPiumaSheet<ContactsStatus>(
      context,
      label: l.contactsSheetTitle,
      builder: (context) => Material(
        type: MaterialType.transparency,
        child: _AddressSheet(source: widget.source, account: widget.account),
      ),
    );
    if (s != null) await _connected(s);
  }

  /// "4 min ago", "at 09:12", "yesterday", "on 3 Dec".
  String _ago(AppLocalizations l, DateTime at, String locale) {
    final now = widget.now();
    final minutes = now.difference(at).inMinutes;
    if (minutes < 1) return l.accountJustNow;
    if (minutes < 60) return l.accountMinutesAgo(minutes);
    final days = civilDaysBetween(at, now);
    if (days == 0) return l.accountAtTime(DateFormat.Hm(locale).format(at));
    if (days == 1) return l.contactsYesterday;
    return l.contactsOnDate(shortDay(at, locale));
  }

  @override
  Widget build(BuildContext context) {
    final s = _status;
    if (s == null || s.state == ContactsState.unavailable) {
      return const SizedBox.shrink();
    }
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final phone = widget.phone;
    final server = safeBidi(s.server);
    final domain = safeBidi(s.domain);
    final provider = safeBidi(s.provider);
    // Google's own server: no address to change.
    final ownServer = s.via == ContactsVia.provider;

    String serverLine() => switch (s.via) {
      ContactsVia.provider => l.contactsFromProvider(provider),
      ContactsVia.account => l.contactsFoundWithAccount(server),
      ContactsVia.address => l.contactsTypedAddress(server),
      ContactsVia.otherSignIn => l.contactsSignedInAs(
        server,
        safeBidi(s.username),
      ),
    };

    final children = <Widget>[];
    final hasSwitch = s.isOn || s.state == ContactsState.off;
    if (hasSwitch) {
      children.add(
        Row(
          children: [
            Expanded(
              child: ExcludeSemantics(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    _Cap(l.contactsTitle),
                    const SizedBox(height: 2),
                    Text(
                      l.contactsSwitch,
                      style: PiumaType.body.copyWith(color: c.fg),
                    ),
                  ],
                ),
              ),
            ),
            const SizedBox(width: 16),
            PiumaSwitch(
              value: s.isOn,
              label: '${l.contactsTitle}: ${l.contactsSwitch}',
              onChanged: _turn,
            ),
          ],
        ),
      );
    } else {
      children.addAll([_Cap(l.contactsTitle), const SizedBox(height: 8)]);
    }

    switch (s.state) {
      case ContactsState.unknown || ContactsState.looking:
        // Google's own server, not the email's (a Workspace domain).
        final where = s.provider.isNotEmpty && server.isNotEmpty
            ? server
            : domain;
        children.add(_StateLine(busy: true, text: l.contactsLooking(where)));
      case ContactsState.syncing:
        children.addAll([
          const SizedBox(height: 12 - _switchRoom),
          _StateLine(
            busy: true,
            text: s.total > 0
                ? l.contactsSyncing(s.done, s.total)
                : l.contactsSyncingStart,
          ),
        ]);
      case ContactsState.on:
        children.addAll([
          const SizedBox(height: 12 - _switchRoom),
          _StateLine(
            dot: c.ok,
            text: switch (s.syncedAt) {
              final at? => l.contactsSynced(s.count, _ago(l, at, locale)),
              null => l.contactsWaiting,
            },
          ),
          const SizedBox(height: 4),
          _Mono(serverLine()),
          if (!_changing)
            _Links([
              _Link(l.contactsSyncNow, _sync),
              if (!ownServer)
                _Link(
                  l.contactsChangeAddress,
                  phone ? _openSheet : () => setState(() => _changing = true),
                ),
            ]),
        ]);
      case ContactsState.failed:
        final problem = switch (s.problem) {
          ContactsProblem.signIn => l.contactsCantSignIn(server),
          ContactsProblem.untrusted => l.contactsUntrusted,
          _ => l.contactsCantReach(server),
        };
        children.addAll([
          const SizedBox(height: 12 - _switchRoom),
          _StateLine(
            dot: c.warn,
            color: c.warn,
            text: switch (s.syncedAt) {
              final at? => l.contactsLastSynced(problem, _ago(l, at, locale)),
              null => problem,
            },
          ),
          const SizedBox(height: 2),
          Text(
            l.contactsStillSuggested(s.count),
            style: PiumaType.small.copyWith(color: c.muted),
          ),
          if (!_changing)
            _Links([
              _Link(l.contactsTryAgain, _sync),
              if (!ownServer)
                _Link(
                  l.contactsChangeAddress,
                  phone ? _openSheet : () => setState(() => _changing = true),
                ),
            ]),
        ]);
      case ContactsState.needsConsent || ContactsState.consentDeclined:
        final declined = s.state == ContactsState.consentDeclined;
        children.addAll([
          Text(
            declined
                ? l.contactsProviderDeclined(provider)
                : l.contactsProviderNeedsOk(provider),
            style: PiumaType.body.copyWith(color: c.fg),
          ),
          const SizedBox(height: 2),
          Text(
            declined
                ? l.contactsMailKeepsWorking
                : l.contactsProviderOkNote(provider),
            style: PiumaType.small.copyWith(color: c.muted),
          ),
          const SizedBox(height: 10 - _SoftButton.room),
          _SoftButton(
            label: declined ? l.contactsTryAgain : l.contactsAllowInBrowser,
            onTap: _allowing ? null : _allow,
          ),
        ]);
      case ContactsState.notFound when ownServer:
        // Google's server is always there: it failed for a while only.
        children.addAll([
          Text(
            l.contactsProviderCantRead(provider),
            style: PiumaType.body.copyWith(color: c.fg),
          ),
          const SizedBox(height: 2),
          Text(
            l.contactsMailKeepsWorking,
            style: PiumaType.small.copyWith(color: c.muted),
          ),
          _Links([
            _Link(
              l.contactsTryAgain,
              () => _look(s, () => widget.source.syncContacts(_id)),
            ),
          ]),
        ]);
      case ContactsState.notFound:
        if (phone) {
          children.addAll([
            Text(
              l.contactsNotFoundShort(domain),
              style: PiumaType.body.copyWith(color: c.fg),
            ),
            _Links([_Link(l.contactsEnterAddress, _openSheet)]),
          ]);
        } else {
          children.addAll([
            Text(
              l.contactsNotFound(domain),
              style: PiumaType.body.copyWith(color: c.fg),
            ),
            _AddressForm(
              source: widget.source,
              account: widget.account,
              onConnected: _connected,
            ),
          ]);
        }
      case ContactsState.oauthRequired:
        children.addAll([
          Text(
            l.contactsGoogleAppPassword,
            style: PiumaType.body.copyWith(color: c.fg),
          ),
          const SizedBox(height: 2),
          Text(
            phone
                ? l.contactsGoogleAppPasswordPhone
                : l.contactsGoogleAppPasswordDesktop,
            style: PiumaType.small.copyWith(color: c.muted),
          ),
          if (!_enteringManual)
            _Links([
              _Link(
                l.contactsEnterAddress,
                phone
                    ? _openSheet
                    : () => setState(() => _enteringManual = true),
              ),
            ]),
          if (_enteringManual && !phone)
            _AddressForm(
              source: widget.source,
              account: widget.account,
              onConnected: _connected,
              onCancel: () => setState(() => _enteringManual = false),
            ),
        ]);
      case ContactsState.off || ContactsState.unavailable:
        break;
    }
    if (_changing && !phone && s.isOn) {
      children.addAll([
        const SizedBox(height: 4),
        _AddressForm(
          source: widget.source,
          account: widget.account,
          onConnected: _connected,
          onCancel: () => setState(() => _changing = false),
        ),
      ]);
    }

    // Links and buttons at the foot bring their own room, inside their
    // targets, as the switch does at the top.
    final foot = switch (children.last) {
      _Links() || _AddressForm() || _SoftButton() => _SoftButton.room,
      _ when s.state == ContactsState.off => _switchRoom,
      _ => 0.0,
    };
    return Padding(
      padding: const EdgeInsets.only(top: 14),
      child: Semantics(
        container: true,
        child: Container(
          padding: EdgeInsets.fromLTRB(
            14,
            12 - (hasSwitch ? _switchRoom : 0),
            14,
            12 - foot,
          ),
          decoration: BoxDecoration(
            color: c.surface,
            border: Border.all(color: c.line),
            borderRadius: BorderRadius.circular(PiumaRadius.card),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: children,
          ),
        ),
      ),
    );
  }
}

/// What the switch's target adds above and below its row of text.
const _switchRoom = 4.0;

/// "CONTACTS", as the Connection card's label.
class _Cap extends StatelessWidget {
  const _Cap(this.text);
  final String text;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Semantics(
      header: true,
      child: Text(
        text.toUpperCase(),
        style: PiumaType.small.copyWith(
          fontSize: PiumaFontSize.label,
          fontWeight: FontWeight.w600,
          letterSpacing: 0.72,
          color: c.muted,
        ),
      ),
    );
  }
}

/// The dot (or the spinner) and what is going on.
class _StateLine extends StatelessWidget {
  const _StateLine({
    required this.text,
    this.dot,
    this.busy = false,
    this.color,
  });

  final String text;
  final Color? dot;
  final bool busy;
  final Color? color;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Semantics(
      liveRegion: true,
      child: Row(
        children: [
          if (busy)
            const _Spinner()
          else
            Container(
              width: 8,
              height: 8,
              decoration: BoxDecoration(
                color: dot ?? c.ok,
                shape: BoxShape.circle,
              ),
            ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              text,
              style: PiumaType.body.copyWith(color: color ?? c.fg),
            ),
          ),
        ],
      ),
    );
  }
}

class _Mono extends StatelessWidget {
  const _Mono(this.text);
  final String text;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Text(
      text,
      style: PiumaType.mono.copyWith(
        fontSize: PiumaFontSize.label,
        height: 1.5,
        color: c.muted,
      ),
    );
  }
}

/// "Sync now   Change address".
class _Links extends StatelessWidget {
  const _Links(this.links);
  final List<Widget> links;

  @override
  Widget build(BuildContext context) => Wrap(spacing: 20, children: links);
}

class _Link extends StatelessWidget {
  const _Link(this.label, this.onTap, {this.small = false});

  final String label;
  final VoidCallback? onTap;
  final bool small;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      target: PiumaTouch.target,
      targetAlign: AlignmentDirectional.centerStart,
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 6),
        child: ExcludeSemantics(
          child: Text(
            label,
            style: (small ? PiumaType.small : PiumaType.body).copyWith(
              color: c.accentText,
              fontWeight: FontWeight.w500,
            ),
          ),
        ),
      ),
    );
  }
}

/// A small arc that turns while looking or syncing; still with reduce
/// motion.
class _Spinner extends StatefulWidget {
  const _Spinner();

  @override
  State<_Spinner> createState() => _SpinnerState();
}

class _SpinnerState extends State<_Spinner>
    with SingleTickerProviderStateMixin {
  late final _turn = AnimationController(
    vsync: this,
    duration: PiumaMotion.pulse,
  );

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (reduceMotion(context)) {
      _turn.stop();
    } else if (!_turn.isAnimating) {
      _turn.repeat();
    }
  }

  @override
  void dispose() {
    _turn.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return RotationTransition(
      turns: _turn,
      child: SizedBox.square(
        dimension: 12,
        child: CustomPaint(
          painter: _Arc(track: c.busy, arc: c.accent),
        ),
      ),
    );
  }
}

class _Arc extends CustomPainter {
  const _Arc({required this.track, required this.arc});
  final Color track;
  final Color arc;

  @override
  void paint(Canvas canvas, Size size) {
    final rect = (Offset.zero & size).deflate(1);
    final pen = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 2;
    canvas.drawOval(rect, pen..color = track);
    canvas.drawArc(rect, -2.36, 1.57, false, pen..color = arc);
  }

  @override
  bool shouldRepaint(_Arc old) => old.track != track || old.arc != arc;
}

/// The address field of the card and of the phone's sheet.
class _Field extends StatelessWidget {
  const _Field({
    required this.controller,
    required this.label,
    this.hint,
    this.obscure = false,
    this.mono = false,
    this.autofocus = false,
    this.onSubmitted,
  });

  final TextEditingController controller;
  final String label;
  final String? hint;
  final bool obscure;
  final bool mono;
  final bool autofocus;
  final VoidCallback? onSubmitted;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Container(
      margin: const EdgeInsets.only(top: 8),
      padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 9),
      decoration: BoxDecoration(
        color: c.surface,
        border: Border.all(color: c.ring),
        borderRadius: BorderRadius.circular(PiumaRadius.field),
      ),
      child: Semantics(
        label: label,
        textField: true,
        child: TextField(
          controller: controller,
          obscureText: obscure,
          autofocus: autofocus,
          autocorrect: false,
          enableSuggestions: false,
          keyboardType: mono ? TextInputType.url : null,
          onSubmitted: onSubmitted == null ? null : (_) => onSubmitted!(),
          cursorColor: c.accent,
          style: (mono ? PiumaType.mono : PiumaType.body).copyWith(color: c.fg),
          decoration: InputDecoration.collapsed(
            hintText: hint ?? label,
            hintStyle: PiumaType.body.copyWith(color: c.muted),
          ),
        ),
      ),
    );
  }
}

/// What the address form says went wrong.
String _errorText(AppLocalizations l, Object e) => switch (e) {
  AddAccountException(error: AddAccountError.wrongPassword) =>
    l.contactsWrongPassword,
  AddAccountException(error: AddAccountError.unreachable) =>
    l.contactsNoBookThere,
  AddAccountException(error: AddAccountError.insecure) => l.contactsInsecure,
  AddAccountException(error: AddAccountError.certificate) => l.errorCertificate,
  AddAccountException(error: AddAccountError.untrusted) =>
    l.contactsUntrustedAddress,
  AddAccountException(error: AddAccountError.keychain) => l.errorKeychain,
  AddAccountException(error: AddAccountError.noKeyring) => l.errorNoKeyring,
  _ => l.calFailed,
};

/// Whether a typed address holds a user name or password
/// ("https://alex:secret@dav.example.com/").
bool _hasSignIn(String url) =>
    Uri.tryParse(url.contains('://') ? url : 'https://$url')
        ?.userInfo
        .isNotEmpty ??
    false;

/// The address typed by the person, with the account's sign-in or
/// another one, and Connect.
mixin _Connecting<T extends StatefulWidget> on State<T> {
  final address = TextEditingController();
  final username = TextEditingController();
  final password = TextEditingController();
  bool other = false;
  bool busy = false;
  String? error;

  MailSource get source;
  MailAccount get account;

  /// Connects, and on success hands the result on (Connect, or Enter in
  /// a field).
  Future<void> go();

  @override
  void dispose() {
    address.dispose();
    username.dispose();
    password.dispose();
    super.dispose();
  }

  Future<ContactsStatus?> connect() async {
    final url = address.text.trim();
    if (url.isEmpty || busy) return null;
    final l = AppLocalizations.of(context);
    final user = username.text.trim();
    // Another sign-in is never the account's: it needs its own user name.
    final problem = other && user.isEmpty
        ? l.contactsUsernameNeeded
        : _hasSignIn(url)
        ? l.contactsNoSignInInAddress
        : null;
    if (problem != null) {
      setState(() => error = problem);
      return null;
    }
    setState(() {
      busy = true;
      error = null;
    });
    try {
      final s = await source.connectContacts(
        account.id,
        url,
        other: other ? (username: user, password: password.text) : null,
      );
      if (mounted) setState(() => busy = false);
      return s;
    } catch (e) {
      if (mounted) {
        setState(() {
          busy = false;
          error = _errorText(l, e);
        });
      }
      return null;
    }
  }

  List<Widget> otherFields(AppLocalizations l) => [
    if (other) ...[
      _Field(controller: username, label: l.contactsUsername),
      _Field(
        controller: password,
        label: l.calPassword,
        obscure: true,
        onSubmitted: go,
      ),
    ],
  ];
}

class _AddressForm extends StatefulWidget {
  const _AddressForm({
    required this.source,
    required this.account,
    required this.onConnected,
    this.onCancel,
  });

  final MailSource source;
  final MailAccount account;
  final ValueChanged<ContactsStatus> onConnected;
  final VoidCallback? onCancel;

  @override
  State<_AddressForm> createState() => _AddressFormState();
}

class _AddressFormState extends State<_AddressForm>
    with _Connecting<_AddressForm> {
  @override
  MailSource get source => widget.source;
  @override
  MailAccount get account => widget.account;

  @override
  Future<void> go() async {
    final s = await connect();
    if (s != null) widget.onConnected(s);
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        _Field(
          controller: address,
          label: l.contactsAddressLabel,
          hint: 'https://dav.example.com/',
          mono: true,
          autofocus: widget.onCancel != null,
          onSubmitted: go,
        ),
        ...otherFields(l),
        Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            if (!other)
              Padding(
                padding: const EdgeInsetsDirectional.only(end: 6),
                child: Text(
                  l.contactsUsesAccount,
                  style: PiumaType.small.copyWith(color: c.muted),
                ),
              ),
            _Link(
              other ? l.contactsAccountSignIn : l.contactsOtherSignIn,
              () => setState(() => other = !other),
              small: true,
            ),
          ],
        ),
        if (error case final e?)
          Semantics(
            liveRegion: true,
            child: Text(e, style: PiumaType.small.copyWith(color: c.danger)),
          ),
        const SizedBox(height: 2),
        Row(
          children: [
            _SoftButton(label: l.contactsConnect, onTap: busy ? null : go),
            if (widget.onCancel case final cancel?) ...[
              const SizedBox(width: 20),
              _Link(l.cancel, cancel),
            ],
          ],
        ),
      ],
    );
  }
}

/// The phone's sheet for the address (`ContactsStatesToApprove`, phone).
class _AddressSheet extends StatefulWidget {
  const _AddressSheet({required this.source, required this.account});

  final MailSource source;
  final MailAccount account;

  @override
  State<_AddressSheet> createState() => _AddressSheetState();
}

class _AddressSheetState extends State<_AddressSheet>
    with _Connecting<_AddressSheet> {
  @override
  MailSource get source => widget.source;
  @override
  MailAccount get account => widget.account;

  @override
  Future<void> go() async {
    final s = await connect();
    if (s != null && mounted) Navigator.of(context).pop(s);
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Center(
            child: Container(
              width: 36,
              height: 4,
              margin: const EdgeInsets.only(bottom: 14),
              decoration: BoxDecoration(
                color: c.ring,
                borderRadius: BorderRadius.circular(4),
              ),
            ),
          ),
          Semantics(
            header: true,
            child: Text(
              l.contactsSheetTitle,
              style: PiumaType.body.copyWith(
                fontSize: 18,
                fontWeight: FontWeight.w600,
                color: c.fg,
              ),
            ),
          ),
          const SizedBox(height: 6),
          Text(
            l.contactsSheetBody,
            style: PiumaType.small.copyWith(color: c.muted),
          ),
          _Field(
            controller: address,
            label: l.contactsAddressLabel,
            hint: 'https://dav.example.com/',
            mono: true,
            autofocus: true,
            onSubmitted: go,
          ),
          ...otherFields(l),
          if (!other) ...[
            const SizedBox(height: 10),
            Text(
              l.contactsSignsInAs(bidiArg(context, widget.account.email)),
              style: PiumaType.small.copyWith(color: c.muted),
            ),
          ],
          _Link(
            other ? l.contactsAccountSignIn : l.contactsOtherSignIn,
            () => setState(() => other = !other),
            small: true,
          ),
          if (error case final e?)
            Semantics(
              liveRegion: true,
              child: Text(e, style: PiumaType.small.copyWith(color: c.danger)),
            ),
          const SizedBox(height: 6),
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              PiumaButton(
                label: l.cancel,
                kind: PiumaButtonKind.tertiary,
                onPressed: () => Navigator.of(context).pop(),
              ),
              const SizedBox(width: 8),
              PiumaButton(
                label: l.contactsConnect,
                onPressed: busy ? null : go,
              ),
            ],
          ),
        ],
      ),
    );
  }
}

/// "Connect" on the card: the soft button of the canvas.
class _SoftButton extends StatelessWidget {
  const _SoftButton({required this.label, required this.onTap});

  /// The empty room above and below the button, inside its target.
  static const room = (PiumaTouch.target - _height) / 2;
  static const _height = 34.0;

  final String label;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      target: PiumaTouch.target,
      child: ExcludeSemantics(
        child: Container(
          height: _height,
          padding: const EdgeInsets.symmetric(horizontal: 14),
          alignment: Alignment.center,
          decoration: BoxDecoration(
            color: c.soft,
            borderRadius: BorderRadius.circular(PiumaRadius.button),
          ),
          child: Text(
            label,
            style: PiumaType.small.copyWith(
              fontWeight: FontWeight.w600,
              color: c.accentText,
            ),
          ),
        ),
      ),
    );
  }
}
