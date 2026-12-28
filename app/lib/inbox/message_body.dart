import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter/material.dart' show SelectionArea;
import 'package:flutter/rendering.dart' show SelectedContent;
import 'package:flutter/widgets.dart';

import '../design/icons.dart';
import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';
import '../compose/quoting.dart' show readerSelection;
import '../l10n/app_localizations.dart';
import '../mail/mail_source.dart';
import '../widgets/bidi.dart';
import '../widgets/button.dart';
import '../widgets/dialog.dart';
import '../widgets/link_target.dart';
import '../widgets/links.dart';
import '../widgets/switch.dart';

/// Remote images already asked for, shared by every message so going back
/// to one doesn't ask the server again.
class RemoteImages {
  RemoteImages(this.source, {this.message});

  final MailSource source;

  /// The message the images are in, for its download limit
  /// ([MailSource.fetchImage]).
  final String? message;

  /// The same, for the images of [message].
  RemoteImages of(String message) => RemoteImages(source, message: message);

  static const _max = 120;
  static final _cache = <String, Future<Uint8List>>{};

  Future<Uint8List> get(String url) {
    final hit = _cache.remove(url);
    if (hit != null) return _cache[url] = hit;
    final future = source.fetchImage(url, message: message);
    _cache[url] = future;
    future.catchError((Object _) {
      _cache.remove(url);
      return Uint8List(0);
    });
    while (_cache.length > _max) {
      _cache.remove(_cache.keys.first);
    }
    return future;
  }

  /// Forgets everything, for tests.
  static void clear() => _cache.clear();
}

/// The blocks of a readable message, drawn with the app's own type.
class MessageBody extends StatelessWidget {
  const MessageBody({
    super.key,
    required this.readable,
    required this.images,
    required this.showRemote,
    this.article = false,
    this.dateChip,
  });

  final Readable readable;
  final RemoteImages images;

  /// What goes under a block with a day found in it ("Add Friday 10:00 to
  /// calendar"); the day's words get a dashed underline.
  final Widget Function(FoundDate date)? dateChip;

  /// Larger text with more air, as `DesktopEdicola` sets a newsletter.
  final bool article;

  /// Remote images may load.
  final bool showRemote;

  @override
  Widget build(BuildContext context) {
    final children = <Widget>[];
    BodyBlock? previous;
    final dates = dateChip == null ? const <FoundDate>[] : readable.dates;
    for (final (i, b) in readable.blocks.indexed) {
      if (previous != null) {
        children.add(SizedBox(height: _gap(previous, b, article)));
      }
      final found = [
        for (final d in dates)
          if (d.block == i) d,
      ];
      children.add(
        _block(context, b, [for (final d in found) (d.start, d.end)]),
      );
      for (final d in found) {
        children.add(
          Padding(
            padding: EdgeInsetsDirectional.only(
              start: 14.0 * b.quote.clamp(0, 4),
            ),
            // The chip is the app's, not the email's: a selection over it
            // neither copies nor quotes its words.
            child: SelectionContainer.disabled(child: dateChip!(d)),
          ),
        );
      }
      previous = b;
    }
    return _ReaderSelection(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: children,
      ),
    );
  }

  static double _gap(BodyBlock a, BodyBlock b, bool article) {
    if (a.kind == BlockKind.listItem && b.kind == BlockKind.listItem) {
      return PiumaSpace.s4;
    }
    if (b.kind == BlockKind.heading) return PiumaSpace.s24;
    return article ? 18 : 14;
  }

  Widget _block(
    BuildContext context,
    BodyBlock b, [
    List<(int, int)> marks = const [],
  ]) {
    final c = PiumaTheme.of(context);
    final base = TextStyle(
      fontFamily: PiumaFonts.sans,
      fontSize: article ? 18 : 16,
      height: article ? 1.7 : 1.65,
      color: b.quote > 0 ? c.muted : c.fg,
    );
    Widget child = switch (b.kind) {
      BlockKind.image => _BodyImageView(
        image: b.image!,
        images: images,
        showRemote: showRemote,
      ),
      BlockKind.rule => Container(height: 1, color: c.line),
      BlockKind.heading => _Spans(
        spans: b.spans,
        style: base.copyWith(
          fontSize: b.level <= 1 ? 22 : 18,
          height: 1.3,
          fontWeight: FontWeight.w600,
          letterSpacing: b.level <= 1 ? -0.44 : -0.18,
        ),
      ),
      BlockKind.code => Container(
        width: double.infinity,
        padding: const EdgeInsets.all(PiumaSpace.s12),
        decoration: BoxDecoration(
          color: c.bg,
          borderRadius: BorderRadius.circular(PiumaRadius.field),
          border: Border.all(color: c.line),
        ),
        child: _Spans(
          spans: b.spans,
          style: PiumaType.mono.copyWith(color: c.fg, height: 1.5),
        ),
      ),
      BlockKind.listItem => Padding(
        padding: EdgeInsetsDirectional.only(
          start: 18.0 * (b.level - 1).clamp(0, 6),
        ),
        // Its marker and its words are one paragraph to a selection:
        // copied, they come out as "• words", whichever way it reads. The
        // marker is drawn on its own, so its words keep their indent, and
        // its words' paragraph puts it first in a copy: side by side,
        // Flutter would order the two left to right on screen.
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            SizedBox(
              width: 24,
              child: SelectionContainer.disabled(
                child: Text(b.marker, style: base.copyWith(color: c.muted)),
              ),
            ),
            Expanded(
              child: _Spans(
                spans: b.spans,
                style: base,
                marks: marks,
                marker: b.marker,
              ),
            ),
          ],
        ),
      ),
      BlockKind.paragraph => _Spans(spans: b.spans, style: base, marks: marks),
    };
    for (var i = 0; i < b.quote.clamp(0, 4); i++) {
      child = Container(
        padding: const EdgeInsetsDirectional.only(start: 14),
        decoration: BoxDecoration(
          border: BorderDirectional(start: BorderSide(color: c.line, width: 2)),
        ),
        child: child,
      );
    }
    return child;
  }
}

/// Text runs with their looks; links open outside the app, after a check
/// when they lie about where they go.
class _Spans extends StatefulWidget {
  const _Spans({
    required this.spans,
    required this.style,
    this.marks = const [],
    this.marker = '',
  });

  final List<BodySpan> spans;
  final TextStyle style;

  /// A list item's marker, drawn beside the paragraph: a selection from
  /// its first word copies it too, as "• words".
  final String marker;

  /// Ranges of the text, in UTF-16 units, drawn with a dashed underline.
  final List<(int, int)> marks;

  @override
  State<_Spans> createState() => _SpansState();
}

class _SpansState extends State<_Spans> {
  final _taps = <LinkPressRecognizer>[];
  final _selection = _WithoutInserted();

  /// The link under the pointer, if any.
  String? _hovering;

  @override
  void deactivate() {
    // Closed under the pointer: where the link went doesn't stay shown.
    // This can happen mid-build (J opens the next message), so the line
    // changes after the frame.
    if (_hovering case final url?) LinkTarget.hideLater(context, url);
    _hovering = null;
    super.deactivate();
  }

  @override
  void dispose() {
    for (final t in _taps) {
      t.dispose();
    }
    _selection.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    for (final t in _taps) {
      t.dispose();
    }
    _taps.clear();
    final children = <InlineSpan>[];
    // What the paragraph holds, and where in it the isolates this widget
    // added around links sit: a copy or a quote leaves out exactly those.
    final shown = StringBuffer();
    final inserted = <int>{};
    void add(String text, {bool ours = false}) {
      if (ours) inserted.add(shown.length);
      shown.write(text);
    }

    var at = 0;
    for (final s in widget.spans) {
      LinkPressRecognizer? tap;
      if (s.link case final link?) {
        // A tap opens it; a long press, on a phone, shows where it goes.
        tap = LinkPressRecognizer()
          ..onTapLink = (() => openBodyLink(context, link, s))
          ..onLongPress = (() => showLinkTarget(
            context,
            link,
            onOpen: () => openBodyLink(context, link, s),
          ));
        _taps.add(tap);
      }
      final style = TextStyle(
        fontWeight: s.bold ? FontWeight.w600 : null,
        fontStyle: s.italic ? FontStyle.italic : null,
        fontFamily: s.code ? PiumaFonts.mono : null,
        color: tap != null ? c.accentText : null,
        decoration: tap != null ? TextDecoration.underline : null,
        decorationColor: c.accentText.withValues(alpha: 0.4),
      );
      final marked = TextStyle(
        color: tap != null ? c.accentText : c.fg,
        decoration: TextDecoration.underline,
        decorationStyle: TextDecorationStyle.dashed,
        decorationColor: c.muted,
      );
      // Cut the run where a found day begins and ends.
      final cuts = <int>{0, s.text.length};
      for (final (from, to) in widget.marks) {
        for (final x in [from - at, to - at]) {
          if (x > 0 && x < s.text.length) cuts.add(x);
        }
      }
      final points = cuts.toList()..sort();
      // A link's text is the sender's: its own direction controls are
      // made harmless (same length, so the marks above still line up) and,
      // with other text around it, it is isolated, so an override there
      // can't reorder what it says either.
      final text = tap != null ? safeBidi(s.text) : s.text;
      final isolated = tap != null && widget.spans.length > 1;
      if (isolated) {
        add('\u2068', ours: true);
        children.add(const TextSpan(text: '\u2068'));
      }
      for (var i = 0; i + 1 < points.length; i++) {
        final from = at + points[i];
        final inMark = widget.marks.any((m) => from >= m.$1 && from < m.$2);
        final piece = text.substring(points[i], points[i + 1]);
        add(piece);
        children.add(
          TextSpan(
            text: piece,
            style: inMark ? style.merge(marked) : style,
            mouseCursor: tap != null ? SystemMouseCursors.click : null,
            recognizer: tap,
            // Where it goes, whatever its text says.
            onEnter: s.link == null
                ? null
                : (_) {
                    _hovering = s.link;
                    LinkTarget.show(context, s.link);
                  },
            // Also called after the message closed under the pointer:
            // [deactivate] has cleared the line then.
            onExit: s.link == null
                ? null
                : (_) {
                    _hovering = null;
                    if (mounted) LinkTarget.show(context, null);
                  },
          ),
        );
      }
      if (isolated) {
        add('\u2069', ours: true);
        children.add(const TextSpan(text: '\u2069'));
      }
      at += s.text.length;
    }
    _selection
      ..text = shown.toString()
      ..inserted = inserted
      ..marker = widget.marker;
    return SelectionContainer(
      delegate: _selection,
      child: Text.rich(TextSpan(style: widget.style, children: children)),
    );
  }
}

/// The selection of one paragraph of the reader, which copies (and
/// quotes) its text, after a list item's marker, without the isolates
/// [_SpansState] put around links:
/// they are layout, not the email's text. They are left out by where
/// they are, not by what they are, so the same characters written by the
/// sender come out as they were written.
class _WithoutInserted extends StaticSelectionContainerDelegate {
  /// The paragraph's text, as drawn.
  String text = '';

  /// Offsets in [text], in UTF-16 units, of the characters the reader
  /// added.
  Set<int> inserted = const {};

  /// A list item's marker, copied before the words when the selection
  /// comes into the item from the text above it: one that starts within
  /// the item, even at its first word, copies only what it covers.
  String marker = '';

  @override
  SelectedContent? getSelectedContent() {
    final range = getSelection();
    if (range == null) return null;
    final start = math.min(range.startOffset, range.endOffset);
    final end = math.min(
      math.max(range.startOffset, range.endOffset),
      text.length,
    );
    final out = StringBuffer();
    for (var i = start; i < end; i++) {
      if (!inserted.contains(i)) out.writeCharCode(text.codeUnitAt(i));
    }
    // The marker goes with words only (not with an isolate alone), and
    // only from the start of the item: the isolates before its first word
    // don't count.
    final fromStart = Iterable.generate(start).every(inserted.contains);
    if (marker.isNotEmpty &&
        out.isNotEmpty &&
        fromStart &&
        _JoinedDelegate.enteredFromAbove) {
      return SelectedContent(plainText: '$marker $out');
    }
    return SelectedContent(plainText: out.toString());
  }
}

/// The reader's [SelectionArea]. What is selected can be quoted in a
/// reply; copied or quoted, its paragraphs come out a blank line apart
/// ([_Joined]) and without the isolates the reader put around links
/// ([_WithoutInserted]).
class _ReaderSelection extends StatelessWidget {
  const _ReaderSelection({required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) => SelectionArea(
    // A reply can quote only the words selected (Settings › Writing).
    onSelectionChanged: (picked) => readerSelection.value = picked?.plainText,
    child: _Joined(separator: '\n\n', child: child),
  );
}

/// A part of the reader whose selected pieces, copied or quoted, come
/// out with [separator] between them. Flutter's own selection puts
/// nothing there, so paragraphs would run into each other.
class _Joined extends StatefulWidget {
  const _Joined({required this.separator, required this.child});

  final String separator;
  final Widget child;

  @override
  State<_Joined> createState() => _JoinedState();
}

class _JoinedState extends State<_Joined> {
  late final _delegate = _JoinedDelegate(widget.separator);

  @override
  void didUpdateWidget(_Joined old) {
    super.didUpdateWidget(old);
    _delegate.separator = widget.separator;
  }

  @override
  void dispose() {
    _delegate.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) =>
      SelectionContainer(delegate: _delegate, child: widget.child);
}

class _JoinedDelegate extends StaticSelectionContainerDelegate {
  _JoinedDelegate(this.separator);

  String separator;

  /// While a [_JoinedDelegate] gathers what is selected: whether the
  /// selection already covers something before the piece being asked,
  /// so it comes into that piece from above.
  static bool get enteredFromAbove => _enteredFromAbove;
  static bool _enteredFromAbove = false;

  @override
  SelectedContent? getSelectedContent() {
    final outer = _enteredFromAbove;
    final selected = <String>[];
    try {
      for (final s in selectables) {
        _enteredFromAbove = outer || selected.isNotEmpty;
        if (s.getSelectedContent() case final SelectedContent c) {
          selected.add(c.plainText);
        }
      }
    } finally {
      _enteredFromAbove = outer;
    }
    if (selected.isEmpty) return null;
    // A piece with nothing in it (only the reader's isolates, say) gets
    // no separator of its own.
    final pieces = selected.where((t) => t.isNotEmpty);
    return SelectedContent(plainText: pieces.join(separator));
  }
}

/// Opens a link from a message. A link whose text shows another address
/// asks first.
Future<void> openBodyLink(
  BuildContext context,
  String link, [
  BodySpan? span,
]) => openLink(
  context,
  link,
  shown: span != null && span.suspicious
      ? safeBidi(shownAddress(span.text, link))
      : null,
);

/// The address in the text of a suspicious [link], to name it alone in the
/// question ("Visit https://bank.example today" shows the address). It is
/// one that names another site than the link's, as the engine looks for it
/// (`misleading` in core/src/reading.rs): the first with a scheme or
/// "www.", else the first ending in a common top-level domain. Numbers and
/// the link's own site are never it, and the brackets and punctuation
/// around it are left out. The whole text when none reads as one.
@visibleForTesting
String shownAddress(String text, String link) {
  final words = [
    for (final word in text.split(RegExp(r'\s+')))
      if (word.replaceAll(_wordEdges, '') case final w when w.isNotEmpty) w,
  ];
  if (words.length == 1) return words.single;
  final real = _site(describeLink(link));
  String? site;
  for (final word in words) {
    final address = _addressIn(word);
    if (address == null || address.sites.every((s) => s == real)) continue;
    if (address.explicit) return word;
    site ??= word;
  }
  return site ?? text.trim();
}

/// What is around a word that isn't a letter or a digit: "(", "→", ".".
final _wordEdges = RegExp(r'^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$', unicode: true);

/// The endings that make a word read as a site without "https://" or
/// "www." (the engine's `USER_HOST_TLDS`).
const _siteEndings = {
  'com', 'net', 'org', 'info', 'io', 'co', 'app', 'biz', 'it', 'de', //
  'fr', 'es', 'pt', 'uk', 'eu', 'ch', 'at', 'br', 'us',
};

/// The sites [word] names, when it reads as an address, and whether it says
/// so itself, with a scheme or "www.". Two when it has a user name that is
/// an address too (`www.bank.example@evil.example`).
({List<String> sites, bool explicit})? _addressIn(String word) {
  // As a browser reads it: the dots and full-width characters of UTS #46.
  final plain = String.fromCharCodes([
    for (final c in word.runes)
      if (c == 0x3002 || c == 0xFF61)
        0x2E
      else if (c >= 0xFF01 && c <= 0xFF5E)
        c - 0xFEE0
      else
        c,
  ]).replaceAll('%40', '@');
  // An address inside another's path or query isn't where that one goes.
  final full = RegExp(
    r'^[^.]*?([a-z]+://.+)$',
    caseSensitive: false,
  ).firstMatch(plain)?.group(1);
  final address = full ?? 'https://${plain.split(RegExp('[/?#]')).first}';
  final authority = address
      .substring(address.indexOf('://') + 3)
      .split(RegExp('[/?#]'))
      .first;
  final at = authority.lastIndexOf('@');
  final name = at < 0 ? authority : authority.substring(0, at);
  final explicit = full != null || name.toLowerCase().startsWith('www.');
  if (!explicit && !_readsAsSite(name)) return null;
  final sites = [
    for (final host in {name, authority.substring(at + 1)})
      if (_site(describeLink('https://$host')) case final site?
          when RegExp(r'\.[^\d.]{2,}$').hasMatch(site))
        site,
  ];
  return sites.isEmpty ? null : (sites: sites, explicit: explicit);
}

/// Whether [name] ends as a site does, and not because a space is missing
/// between two sentences ("Thanks.It works").
bool _readsAsSite(String name) {
  final last = name.substring(name.lastIndexOf('.') + 1);
  return last.length < name.length &&
      !RegExp(r'^[A-Z][a-z]$').hasMatch(last) &&
      _siteEndings.contains(last.toLowerCase());
}

/// The site a link goes to, without the dot that may close its host.
String? _site(LinkParts? link) =>
    link?.registrable.replaceFirst(RegExp(r'\.$'), '');

/// Around an email whose sender isn't who they say: every link in it asks
/// before it opens (`ProtectionToApprove` section 2).
class LinksAskFirst extends InheritedWidget {
  const LinksAskFirst({super.key, required this.ask, required super.child});

  final bool ask;

  static bool of(BuildContext context) =>
      context.getInheritedWidgetOfExactType<LinksAskFirst>()?.ask ?? false;

  @override
  bool updateShouldNotify(LinksAskFirst old) => ask != old.ask;
}

/// Opens [link], from an email (its text, its list headers, a card the
/// Vault read from it): the one way such a link opens, so every one of
/// them asks first when it should. It asks with [shown], the address its
/// text showed instead; in an email under [LinksAskFirst]; and when its
/// host isn't one a browser reads for sure ([LinkParts.unreadable]).
/// True when the link opened; false when it couldn't or the person said
/// not to.
Future<bool> openLink(
  BuildContext context,
  String link, {
  String? shown,
}) async {
  final uri = Uri.tryParse(link);
  // Only web pages and addresses: nothing an email names opens another
  // app on the device.
  if (uri == null || !isMailLinkAllowed(uri)) return false;
  final unreadable = describeLink(link)?.unreadable ?? false;
  final impostor = LinksAskFirst.of(context);
  if (shown != null || unreadable || impostor) {
    final open = await showPiumaDialog<bool>(
      context,
      label: AppLocalizations.of(context).suspiciousLinkTitle,
      builder: (context) => _SuspiciousLink(
        shown: shown,
        impostor: impostor,
        unreadable: unreadable,
        uri: uri,
      ),
    );
    if (open != true) return false;
  }
  return launchMailLink(uri);
}

class _SuspiciousLink extends StatelessWidget {
  const _SuspiciousLink({
    required this.shown,
    required this.impostor,
    required this.unreadable,
    required this.uri,
  });

  /// The address the link's text showed, when it isn't where it goes.
  final String? shown;

  /// The email may not be from who it says ([LinksAskFirst]).
  final bool impostor;

  /// The host isn't one a browser reads for sure ([LinkParts.unreadable]).
  final bool unreadable;
  final Uri uri;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    // The host as people read it (Unicode, an IPv6 address in brackets),
    // with its ASCII form when the two differ.
    final parts = describeLink(uri.toString());
    final host = switch (parts) {
      null => uri.host,
      LinkParts(:final host, ascii: final ascii?) => '$host ($ascii)',
      LinkParts(:final host) => host,
    };
    // Every reason it asks, who sent it first.
    final reasons = [
      if (impostor) l.impostorLinkBody(bidiArg(context, host)),
      if (shown case final shown?)
        l.suspiciousLinkBody(bidiArg(context, shown), bidiArg(context, host)),
      if (unreadable) l.unreadableLinkBody(bidiArg(context, host)),
    ];
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            _Badge(icon: PiumaIcon.warning, color: c.warn),
            const SizedBox(width: PiumaSpace.s12),
            Text(
              l.suspiciousLinkTitle,
              style: PiumaType.subtitle.copyWith(color: c.fg),
            ),
          ],
        ),
        for (final (i, reason) in reasons.indexed) ...[
          SizedBox(height: i == 0 ? PiumaSpace.s16 : PiumaSpace.s8),
          Text(reason, style: PiumaType.body.copyWith(color: c.fg)),
        ],
        const SizedBox(height: PiumaSpace.s8),
        Text(
          uri.toString(),
          maxLines: 3,
          overflow: TextOverflow.ellipsis,
          style: PiumaType.mono.copyWith(color: c.muted, fontSize: 12),
        ),
        const SizedBox(height: PiumaSpace.s24),
        Row(
          mainAxisAlignment: MainAxisAlignment.end,
          children: [
            PiumaButton(
              label: l.openAnyway,
              kind: PiumaButtonKind.tertiary,
              onPressed: () => Navigator.of(context).pop(true),
            ),
            const SizedBox(width: PiumaSpace.s8),
            PiumaButton(
              label: l.dontOpen,
              onPressed: () => Navigator.of(context).pop(false),
            ),
          ],
        ),
      ],
    );
  }
}

class _Badge extends StatelessWidget {
  const _Badge({required this.icon, required this.color});

  final PiumaIcon icon;
  final Color color;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Container(
      width: 36,
      height: 36,
      decoration: BoxDecoration(
        color: c.soft,
        borderRadius: BorderRadius.circular(11),
      ),
      alignment: Alignment.center,
      child: PiumaIconView(icon, size: 18, color: color),
    );
  }
}

class _BodyImageView extends StatelessWidget {
  const _BodyImageView({
    required this.image,
    required this.images,
    required this.showRemote,
  });

  final BodyImage image;
  final RemoteImages images;
  final bool showRemote;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return LayoutBuilder(
      builder: (context, constraints) {
        final maxW = constraints.maxWidth;
        final w = image.width;
        final h = image.height;
        // Without a size in the message, a picture not loaded yet takes a
        // small box rather than a wide one, and a loaded one its own size.
        final known = w != null && h != null && w > 0 && h > 0;
        // Small pictures (logos, icons) keep their size; photos fill.
        final width = known
            ? (w < maxW ? w.toDouble() : maxW)
            : (w != null && w > 0
                  ? w.toDouble().clamp(0.0, maxW)
                  : maxW.clamp(0.0, 120.0));
        final height = known
            ? (width / (w / h)).clamp(24.0, 720.0)
            : (w != null && w > 0 ? (width / 2).clamp(24.0, 720.0) : 48.0);

        Widget box(Widget child) => ClipRRect(
          borderRadius: BorderRadius.circular(
            width > 200 ? PiumaRadius.card : PiumaRadius.field,
          ),
          child: SizedBox(width: width, height: height, child: child),
        );

        Widget placeholder({bool failed = false}) => Semantics(
          image: true,
          label: image.alt.isEmpty
              ? AppLocalizations.of(context).imageNotLoaded
              : image.alt,
          child: Container(
            color: c.placeholder,
            alignment: Alignment.center,
            child: height < 40
                ? null
                : Opacity(
                    opacity: 0.7,
                    child: PiumaIconView(
                      failed ? PiumaIcon.blocked : PiumaIcon.image,
                      size: width > 200 ? 22 : 18,
                      color: c.muted,
                    ),
                  ),
          ),
        );

        // Pictures are decoded at the size they are drawn, never larger:
        // a small file can declare a huge picture.
        final ratio = MediaQuery.devicePixelRatioOf(context);
        int decodeWidth(double logical) =>
            (logical * ratio).ceil().clamp(1, 4096).toInt();
        // Drawn to cover its box, a picture wider than the box is decoded
        // wide enough for the box's height.
        final coverWidth = known ? math.max(width, height * w / h) : width;

        // A picture whose size the message doesn't give: as drawn, at most
        // as wide as the text.
        Widget natural(Uint8List bytes) => ClipRRect(
          borderRadius: BorderRadius.circular(PiumaRadius.field),
          child: ConstrainedBox(
            constraints: BoxConstraints(maxWidth: maxW, maxHeight: 720),
            child: Semantics(
              image: true,
              label: image.alt,
              child: Image.memory(
                bytes,
                fit: BoxFit.contain,
                cacheWidth: decodeWidth(maxW),
                gaplessPlayback: true,
                filterQuality: FilterQuality.medium,
                errorBuilder: (_, _, _) => box(placeholder(failed: true)),
              ),
            ),
          ),
        );

        Widget picture(Uint8List bytes) => Semantics(
          image: true,
          label: image.alt,
          child: Image.memory(
            bytes,
            fit: BoxFit.cover,
            cacheWidth: decodeWidth(coverWidth),
            gaplessPlayback: true,
            filterQuality: FilterQuality.medium,
            errorBuilder: (_, _, _) => placeholder(failed: true),
          ),
        );

        Widget linked(Widget framed) => image.link == null
            ? framed
            : MouseRegion(
                cursor: SystemMouseCursors.click,
                onEnter: (_) => LinkTarget.show(context, image.link),
                onExit: (_) => LinkTarget.show(context, null),
                child: GestureDetector(
                  onTap: () => openBodyLink(context, image.link!),
                  onLongPress: () => showLinkTarget(
                    context,
                    image.link!,
                    onOpen: () => openBodyLink(context, image.link!),
                  ),
                  child: framed,
                ),
              );

        Widget content;
        if (image.data case final data? when !known) {
          return linked(natural(data));
        } else if (!known && showRemote) {
          return linked(
            FutureBuilder<Uint8List>(
              future: images.get(image.url),
              builder: (context, snap) {
                if (snap.hasError) return box(placeholder(failed: true));
                if (!snap.hasData) return box(placeholder());
                return PiumaEnter(child: natural(snap.data!));
              },
            ),
          );
        } else if (image.data case final data?) {
          content = picture(data);
        } else if (!showRemote) {
          content = placeholder();
        } else {
          content = FutureBuilder<Uint8List>(
            future: images.get(image.url),
            builder: (context, snap) {
              if (snap.hasError) return placeholder(failed: true);
              if (!snap.hasData) return placeholder();
              return Stack(
                fit: StackFit.expand,
                children: [
                  placeholder(),
                  PiumaEnter(child: picture(snap.data!)),
                ],
              );
            },
          );
        }
        return linked(box(content));
      },
    );
  }
}

/// "Images blocked · 2 trackers stopped", under the sender. Opens
/// [PrivacySheet].
class PrivacyChip extends StatelessWidget {
  const PrivacyChip({
    super.key,
    required this.readable,
    required this.showRemote,
    required this.loading,
    required this.onTap,
  });

  final Readable readable;
  final bool showRemote;
  final bool loading;
  final VoidCallback onTap;

  static String label(
    AppLocalizations l,
    Readable r, {
    required bool showRemote,
    required bool loading,
  }) {
    final n = r.stopped;
    if (r.remoteImages > 0) {
      if (showRemote && loading) return l.privacyLoadingImages;
      if (showRemote) {
        return n > 0 ? l.privacyImagesLoadedStopped : l.privacyImagesLoaded;
      }
      return n > 0 ? l.privacyImagesBlockedStopped(n) : l.privacyImagesBlocked;
    }
    if (r.trackers.isEmpty) return l.privacyLinksCleaned(r.linksCleaned);
    return l.privacyTrackersStopped(n);
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final text = label(l, readable, showRemote: showRemote, loading: loading);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: text,
      // At least a pill's height, taller when the label needs more lines:
      // a narrow phone or large text never cuts it short (#109).
      child: Container(
        constraints: const BoxConstraints(minHeight: 26),
        padding: const EdgeInsetsDirectional.fromSTEB(8, 3, 10, 3),
        decoration: BoxDecoration(
          color: c.bg,
          border: Border.all(color: c.line),
          borderRadius: BorderRadius.circular(PiumaRadius.pill),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            PiumaIconView(PiumaIcon.shield, size: 13, color: c.muted),
            const SizedBox(width: 6),
            Flexible(
              child: Text(
                text,
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: 12,
                  color: c.muted,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// What was stopped in this message, and the image choices: once, always
/// for this sender, or never for anyone untrusted.
class PrivacySheet extends StatefulWidget {
  const PrivacySheet({
    super.key,
    required this.readable,
    required this.sender,
    required this.imagesShown,
    required this.onLoadOnce,
    required this.onTrust,
    required this.onBlockImages,
    this.onOriginal,
  });

  final Readable readable;

  /// The sender's name as the reader shows it.
  final String sender;
  final bool imagesShown;
  final VoidCallback onLoadOnce;
  final ValueChanged<bool> onTrust;
  final ValueChanged<bool> onBlockImages;

  /// Show original layout; null hides the button (a plain email, or no
  /// web view on this system).
  final VoidCallback? onOriginal;

  @override
  State<PrivacySheet> createState() => _PrivacySheetState();
}

class _PrivacySheetState extends State<PrivacySheet> {
  late bool _trusted = widget.readable.trusted;
  late bool _block = widget.readable.blockImages;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final r = widget.readable;
    final rows = <(String, String)>[
      for (final t in r.trackers)
        (
          switch (t.kind) {
            TrackerKind.pixel => l.trackerPixel,
            TrackerKind.font => l.trackerFont,
            TrackerKind.style => l.trackerStyle,
          },
          t.count > 1 ? '${t.host} · ${t.count}' : t.host,
        ),
      if (r.linksCleaned > 0)
        (l.trackerLinks, l.privacyLinksCleaned(r.linksCleaned)),
    ];
    final shown = widget.imagesShown;
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _Badge(icon: PiumaIcon.shield, color: c.accentText),
            const SizedBox(width: PiumaSpace.s12),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    l.privacySheetTitle,
                    style: TextStyle(
                      fontFamily: PiumaFonts.sans,
                      fontSize: 18,
                      height: 1.35,
                      fontWeight: FontWeight.w600,
                      letterSpacing: -0.36,
                      color: c.fg,
                    ),
                  ),
                  Text(
                    l.privacySheetSubtitle,
                    style: TextStyle(
                      fontFamily: PiumaFonts.sans,
                      fontSize: PiumaFontSize.medium,
                      height: 1.35,
                      color: c.muted,
                    ),
                  ),
                ],
              ),
            ),
          ],
        ),
        if (rows.isNotEmpty) ...[
          const SizedBox(height: PiumaSpace.s16),
          Container(
            decoration: BoxDecoration(
              border: Border.all(color: c.line),
              borderRadius: BorderRadius.circular(PiumaRadius.card),
            ),
            child: Column(
              children: [
                for (final (i, (name, detail)) in rows.indexed)
                  Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 14,
                      vertical: PiumaSpace.s12,
                    ),
                    decoration: BoxDecoration(
                      border: i == 0
                          ? null
                          : Border(top: BorderSide(color: c.line)),
                    ),
                    child: Row(
                      children: [
                        PiumaIconView(
                          PiumaIcon.blocked,
                          size: 18,
                          color: c.muted,
                        ),
                        const SizedBox(width: PiumaSpace.s12),
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Text(
                                name,
                                style: TextStyle(
                                  fontFamily: PiumaFonts.sans,
                                  fontSize: PiumaFontSize.medium,
                                  height: 1.3,
                                  fontWeight: FontWeight.w500,
                                  color: c.fg,
                                ),
                              ),
                              Text(
                                detail,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: PiumaType.mono.copyWith(
                                  fontSize: 12,
                                  height: 1.3,
                                  color: c.muted,
                                ),
                              ),
                            ],
                          ),
                        ),
                        Text(
                          l.trackerStopped,
                          style: TextStyle(
                            fontFamily: PiumaFonts.sans,
                            fontSize: 12,
                            fontWeight: FontWeight.w500,
                            color: c.ok,
                          ),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          ),
        ],
        const SizedBox(height: PiumaSpace.s16),
        if (r.remoteImages > 0) ...[
          PiumaButton(
            label: shown ? l.imagesAlreadyLoaded : l.loadImagesOnce,
            size: PiumaButtonSize.touch,
            onPressed: shown ? null : widget.onLoadOnce,
          ),
          const SizedBox(height: PiumaSpace.s8),
        ],
        _TrustButton(
          label: _trusted
              ? l.senderTrusted(bidiArg(context, widget.sender))
              : l.trustSender(bidiArg(context, widget.sender)),
          trusted: _trusted,
          onTap: () {
            setState(() => _trusted = !_trusted);
            widget.onTrust(_trusted);
          },
        ),
        if (widget.onOriginal case final show?) ...[
          const SizedBox(height: PiumaSpace.s8),
          _OutlineButton(
            icon: PiumaIcon.layout,
            label: l.showOriginalLayout,
            onTap: show,
          ),
        ],
        const SizedBox(height: PiumaSpace.s16),
        Container(
          padding: const EdgeInsets.only(
            top: PiumaSpace.s12 - PiumaSwitch.room,
          ),
          decoration: BoxDecoration(
            border: Border(top: BorderSide(color: c.line)),
          ),
          child: Row(
            children: [
              Expanded(
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    vertical: PiumaSwitch.room,
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        l.alwaysBlockImages,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 15,
                          height: 1.3,
                          color: c.fg,
                        ),
                      ),
                      Text(
                        l.alwaysBlockImagesHint,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 12,
                          height: 1.3,
                          color: c.muted,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              PiumaSwitch(
                value: _block,
                label: l.alwaysBlockImages,
                onChanged: (v) {
                  setState(() => _block = v);
                  widget.onBlockImages(v);
                },
              ),
            ],
          ),
        ),
      ],
    );
  }
}

/// A quiet full-width button, like the trust one.
class _OutlineButton extends StatelessWidget {
  const _OutlineButton({
    required this.icon,
    required this.label,
    required this.onTap,
  });

  final PiumaIcon icon;
  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      child: Container(
        height: PiumaButtonSize.touch.height,
        decoration: BoxDecoration(
          color: c.surface,
          border: Border.all(color: c.line),
          borderRadius: BorderRadius.circular(PiumaRadius.row),
        ),
        child: Row(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            PiumaIconView(icon, size: 16, color: c.fg),
            const SizedBox(width: PiumaSpace.s8),
            Text(
              label,
              style: TextStyle(
                fontFamily: PiumaFonts.sans,
                fontSize: 15,
                color: c.fg,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _TrustButton extends StatelessWidget {
  const _TrustButton({
    required this.label,
    required this.trusted,
    required this.onTap,
  });

  final String label;
  final bool trusted;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Semantics(
      button: true,
      toggled: trusted,
      child: PiumaPressable(
        onTap: onTap,
        child: Container(
          height: PiumaButtonSize.touch.height,
          decoration: BoxDecoration(
            color: c.surface,
            border: Border.all(color: c.line),
            borderRadius: BorderRadius.circular(PiumaRadius.row),
          ),
          child: Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              if (trusted) ...[
                PiumaIconView(PiumaIcon.check, size: 16, color: c.ok),
                const SizedBox(width: PiumaSpace.s8),
              ],
              Text(
                label,
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: 15,
                  color: c.fg,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Opens [PrivacySheet] as a centered panel, or from the bottom on the
/// phone, as on `PhonePrivacy`.
Future<void> showPrivacySheet(
  BuildContext context, {
  required Readable readable,
  required String sender,
  required bool imagesShown,
  required VoidCallback onLoadOnce,
  required ValueChanged<bool> onTrust,
  required ValueChanged<bool> onBlockImages,
  VoidCallback? onOriginal,
  bool phone = false,
}) {
  final label = AppLocalizations.of(context).privacySheetTitle;
  Widget sheet(BuildContext context) => PrivacySheet(
    readable: readable,
    sender: sender,
    imagesShown: imagesShown,
    onLoadOnce: () {
      Navigator.of(context).pop();
      onLoadOnce();
    },
    onTrust: onTrust,
    onBlockImages: onBlockImages,
    onOriginal: onOriginal == null
        ? null
        : () {
            Navigator.of(context).pop();
            onOriginal();
          },
  );
  if (!phone) {
    return showPiumaDialog<void>(context, label: label, builder: sheet);
  }
  return showPiumaSheet<void>(
    context,
    label: label,
    builder: (context) {
      final c = PiumaTheme.of(context);
      return Padding(
        padding: const EdgeInsets.fromLTRB(20, 0, 20, 14),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Center(
              child: Container(
                width: 36,
                height: 4,
                margin: const EdgeInsets.only(bottom: PiumaSpace.s16),
                decoration: BoxDecoration(
                  color: c.line,
                  borderRadius: BorderRadius.circular(PiumaRadius.pill),
                ),
              ),
            ),
            sheet(context),
          ],
        ),
      );
    },
  );
}
