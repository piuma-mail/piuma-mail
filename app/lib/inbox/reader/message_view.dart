part of '../reader.dart';

/// One message read in full: the body, its privacy chip and attachments.
/// In a conversation the quoted text at the end is folded away.
/// One message's body, with its privacy chip and attachments.
class MessageView extends StatefulWidget {
  const MessageView({
    super.key,
    required this.source,
    required this.row,
    required this.images,
    this.chipIndent = 0,
    this.hideQuotes = false,
    this.article = false,
    this.now = DateTime.now,
    this.onSubject,
    this.onTranslation,
    this.onLayout,
    this.onReportSpam,
    this.onWarned,
  });

  final MailSource source;
  final MailRow row;
  final RemoteImages images;

  /// Told when the band shows: the phone then shows the address too.
  final VoidCallback? onWarned;

  /// Report spam, offered by the warning band when the sender isn't who
  /// they say.
  final VoidCallback? onReportSpam;

  /// Told how to show the original layout while the email has one and
  /// shows its reading view, and null otherwise: the desktop's More.
  final ValueChanged<VoidCallback?>? onLayout;

  /// The email in the reader's language once it shows translated; null
  /// again on "Original".
  final ValueChanged<Readable?>? onTranslation;

  /// The subject in the reader's language while the email shows
  /// translated; null again on "Original".
  final ValueChanged<String?>? onSubject;

  /// For "Add Friday 10:00 to calendar".
  final DateTime Function() now;
  final double chipIndent;
  final bool hideQuotes;

  /// Set larger, as an article (a newsletter in Newsletters).
  final bool article;

  @override
  State<MessageView> createState() => _MessageViewState();
}

/// The last messages read, per source, so one opened again (or drawn
/// again as its conversation changes) shows its text at once.
final _lastReadable = Expando<Map<Object, Readable>>();

/// The originals made last, per source, by message and whether their
/// images came in.
final _lastOriginal = Expando<Map<(Object, bool), Future<OriginalDoc>>>();

class _MessageViewState extends State<MessageView> {
  /// The images of this message, within its own download limit.
  RemoteImages get _images => widget.images.of(imageBudgetKey(widget.row));

  void _remember(Object key, Readable r) {
    final known = _lastReadable[widget.source] ??= <Object, Readable>{};
    known
      ..remove(key)
      ..[key] = r;
    if (known.length > 24) known.remove(known.keys.first);
  }

  late Future<Readable> _readable;

  /// "Load images once" was pressed for this message.
  bool _loadOnce = false;

  /// Remote images are on their way.
  bool _imagesLoading = false;

  /// The folded quote was opened.
  bool _quotesShown = false;

  /// The original layout, while it shows instead of the reading view.
  Future<OriginalDoc>? _original;

  /// Attachments being fetched, by part.
  final _saving = <int>{};

  /// The language pair last asked about ("de>it"), and what the device
  /// said of it.
  String? _pairFor;
  PairStatus _pair = PairStatus.unsupported;
  int? _pairBytes;

  /// The email in the reader's language, while it shows instead.
  Readable? _translation;
  bool _translating = false;
  double? _progress;

  /// The body is taking long enough to say so.
  bool _slow = false;
  Timer? _slowTimer;

  /// Why the sender isn't who they say, once the body is kept.
  SenderWarning? _warning;

  void _checkSender() {
    widget.source.senderWarning(widget.row).then((w) {
      if (!mounted || w == null) return;
      setState(() => _warning = w);
      widget.onWarned?.call();
    }, onError: (Object _) {});
  }

  @override
  void initState() {
    super.initState();
    // Drawn before: the text is there on the first frame.
    final known = _lastReadable[widget.source]?[widget.row.key];
    if (known != null) {
      _readable = SynchronousFuture(known);
      if (_opensOriginal(known)) _original = _originalOf(known);
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        if (_showRemote(known)) _fetchImages(known);
        _tellLayout(known);
        _checkSender();
      });
      return;
    }
    _readable = _read();
  }

  /// Reads the message, downloading it when it isn't on the device yet.
  Future<Readable> _read() {
    final row = widget.row;
    _slow = false;
    _slowTimer?.cancel();
    _slowTimer = Timer(PiumaMotion.enter, () {
      if (mounted) setState(() => _slow = true);
    });
    final read = widget.source.readable(row).then((r) {
      _slowTimer?.cancel();
      _remember(row.key, r);
      if (mounted && _original == null && _opensOriginal(r)) {
        _original = _originalOf(r);
      }
      if (mounted && _showRemote(r)) _fetchImages(r);
      if (mounted) _tellLayout(r);
      if (mounted) _checkSender();
      return r;
    });
    // It may fail before the page draws again and listens.
    return read..ignore();
  }

  @override
  void dispose() {
    _slowTimer?.cancel();
    widget.onLayout?.call(null);
    super.dispose();
  }

  /// Tells the reader whether "Original layout" can show now.
  void _tellLayout(Readable r) => widget.onLayout?.call(
    _hasOriginal(r) && _original == null ? _showOriginal : null,
  );

  /// An email built as a layout, on a device that can draw it as sent.
  bool _hasOriginal(Readable r) => r.layout && _paperWorks;

  /// An email built as a layout opens in the clean view unless
  /// Settings › Reading says as it was sent (`ImagesToApprove`); the
  /// switch over it goes to the other. Remote images in the original still wait for
  /// consent ([_originalOf]).
  bool _opensOriginal(Readable r) =>
      _hasOriginal(r) && PiumaLook.read(context).openOriginal;

  /// A web view to draw originals with, that hasn't failed to start.
  bool get _paperWorks => originalPaper != null && !originalPaperFailed;

  /// The clean reading view in place of the original.
  void _showClean() {
    setState(() => _original = null);
    _readable.then(_tellLayout, onError: (Object _) {});
  }

  /// The original layout in place of the reading view, as the privacy
  /// sheet's "Show original layout" does.
  void _showOriginal() {
    _readable.then((r) {
      if (!mounted || _original != null) return;
      final doc = _originalOf(r);
      setState(() {
        _original = doc;
      });
      _tellLayout(r);
      // Asked for, so its failure is said; the clean view comes back.
      final messenger = ScaffoldMessenger.maybeOf(context);
      final failed = AppLocalizations.of(context).couldNotLoadMessage;
      doc.then<void>(
        (_) {},
        onError: (Object _) {
          if (mounted) settingsNotice(messenger, failed);
        },
      );
    }, onError: (Object _) {});
  }

  bool _showRemote(Readable r) => _loadOnce || r.trusted || !r.blockImages;

  void _fetchImages(Readable r) {
    final urls = [
      for (final b in r.blocks)
        if (b.image case final i? when i.remote) i.url,
    ];
    if (urls.isEmpty) return;
    setState(() => _imagesLoading = true);
    Future.wait([
      for (final u in urls) _images.get(u).then((_) {}, onError: (_) {}),
    ]).then((_) {
      if (mounted) setState(() => _imagesLoading = false);
    });
  }

  /// Applies a choice about images, then fetches those it allows, in
  /// the original too. [current] is the message as the choice left it.
  void _changeImages(Readable Function() current, void Function() apply) {
    final wasShown = _showRemote(current());
    setState(() {
      apply();
      _readable = SynchronousFuture(current());
    });
    final now = current();
    _remember(widget.row.key, now);
    if (!wasShown && _showRemote(now)) {
      _fetchImages(now);
      if (_original != null) {
        setState(() {
          _original = _originalOf(now);
        });
      }
    }
  }

  /// "Always for this sender" on the images bar: trusts them.
  void _trustSender(Readable r) {
    widget.source.setTrusted(widget.row.fromEmail, true);
    var current = r;
    _changeImages(() => current, () => current = r.copyWith(trusted: true));
  }

  Future<void> _openPrivacy(Readable r) async {
    final row = widget.row;
    var current = r;
    void change(void Function() apply) => _changeImages(() => current, apply);

    await showPrivacySheet(
      context,
      readable: r,
      sender: row.sender,
      imagesShown: _showRemote(r),
      onLoadOnce: () => change(() => _loadOnce = true),
      onTrust: (trusted) {
        widget.source.setTrusted(row.fromEmail, trusted);
        change(() => current = current.copyWith(trusted: trusted));
      },
      onBlockImages: (block) {
        widget.source.setBlockRemoteImages(block);
        change(() => current = current.copyWith(blockImages: block));
      },
      onOriginal: _hasOriginal(r)
          ? () {
              setState(() {
                _original = _originalOf(current);
              });
              _tellLayout(current);
            }
          : null,
      phone: MediaQuery.sizeOf(context).width < phoneWidth,
    );
  }

  /// Asks once per pair whether Translate can be offered.
  void _askPair(String? from, String to) {
    final key = '$from>$to';
    if (_pairFor == key) return;
    _pairFor = key;
    _pair = PairStatus.unsupported;
    if (from == null || from == to) return;
    final engine = Translator.engine;
    engine.status(from, to).then((s) async {
      final bytes = s == PairStatus.download
          ? await engine.downloadSize(from, to)
          : null;
      if (mounted && _pairFor == key) {
        setState(() {
          _pair = s;
          _pairBytes = bytes;
        });
      }
    }, onError: (_) {});
  }

  Future<void> _translate(Readable r, String to) async {
    final l = AppLocalizations.of(context);
    final messenger = ScaffoldMessenger.maybeOf(context);
    setState(() {
      _translating = true;
      _progress = null;
    });
    try {
      final (t, subject) = await Translator.readable(
        r,
        from: r.language!,
        to: to,
        subject: widget.onSubject == null ? null : widget.row.subject,
        progress: (p) {
          if (!mounted) return;
          setState(() {
            if (p < 0) {
              // Downloaded: the pill says "Translating…" from here.
              _pair = PairStatus.ready;
              _progress = null;
            } else {
              _progress = p;
            }
          });
        },
      );
      if (!mounted) return;
      setState(() {
        _translation = t;
        _pair = PairStatus.ready;
      });
      widget.onTranslation?.call(t);
      if (subject != null) widget.onSubject?.call(subject);
    } catch (e) {
      final from = r.language!;
      messenger
        ?..clearSnackBars()
        ..showSnackBar(
          SnackBar(
            content: Text(
              e is TranslateNeedsDownload
                  ? l.translateNeedsDownload(
                      bidiArg(context, l.languageName(from)),
                      bidiArg(context, l.languageName(to)),
                    )
                  : l.translateFailed,
            ),
            behavior: SnackBarBehavior.floating,
            width: 360,
          ),
        );
    } finally {
      if (mounted) setState(() => _translating = false);
    }
  }

  /// The original as the engine made it, shared with a view of the same
  /// message drawn again, so it isn't made (and loaded) twice.
  Future<OriginalDoc> _originalOf(Readable r) {
    final known = _lastOriginal[widget.source] ??= {};
    final key = (widget.row.key, _showRemote(r));
    final hit = known.remove(key);
    final doc = hit ?? widget.source.original(widget.row, loadImages: key.$2);
    known[key] = doc;
    if (known.length > 12) known.remove(known.keys.first);
    // The clean view in place of an original that can't be made, rather
    // than an empty sheet.
    doc.then<void>(
      (_) {},
      onError: (Object _) {
        if (identical(known[key], doc)) known.remove(key);
        if (mounted && _original == doc) _showClean();
      },
    );
    return doc;
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final into =
        PiumaLook.of(context).translateInto ?? Translator.languageOf(locale);
    final phone = MediaQuery.sizeOf(context).width < phoneWidth;
    return FutureBuilder<Readable>(
      future: _readable,
      builder: (context, snap) {
        // While it is read again the last error is still in [snap].
        if (snap.hasError && snap.connectionState == ConnectionState.done) {
          return Padding(
            padding: const EdgeInsets.only(top: 22),
            child: LoadFailed(
              text: l.couldNotLoadMessage,
              onRetry: () => setState(() {
                _readable = _read();
              }),
              phone: phone,
            ),
          );
        }
        final r = snap.data;
        if (r == null) {
          // Most bodies are here in a frame or two: "Loading…" only for
          // one that takes a while, so opening a message doesn't blink.
          return Padding(
            padding: const EdgeInsets.only(top: 22),
            child: _slow
                ? Text(
                    l.loading,
                    style: TextStyle(fontSize: 15, color: c.muted),
                  )
                : const SizedBox.shrink(),
          );
        }
        final remote = _showRemote(r);
        // Translate turned off in Settings › Features: no offer, and no
        // language is looked up or downloaded.
        final translating = widget.source.features.value.translate;
        if (translating) _askPair(r.language, into);
        final translation = _translation;
        final shown = translation ?? r;
        final quote = widget.hideQuotes && !_quotesShown
            ? shown.quoteStart
            : shown.blocks.length;
        final offer =
            translating &&
            translation == null &&
            _original == null &&
            _pair != PairStatus.unsupported;
        final warning = _warning;
        final layout = _hasOriginal(r) && translation == null;
        final askImages = !remote && r.remoteImages > 0;
        final column = Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (warning != null)
              Padding(
                padding: EdgeInsets.only(top: phone ? 14 : 16),
                child: SenderWarningBand(
                  warning: warning,
                  phone: phone,
                  onReportSpam: widget.onReportSpam,
                ),
              ),
            MessageAsksBar(
              key: ValueKey(widget.row.key),
              source: widget.source,
              row: widget.row,
              phone: phone,
            ),
            if (r.hasPrivacyNews || offer || layout)
              Padding(
                padding: EdgeInsetsDirectional.only(
                  start: widget.chipIndent,
                  top: 8,
                ),
                // The view switch sits at the end of the chips' row while
                // they all fit, else on a line of its own: a phone held
                // upright never cuts the chip's label short.
                child: SizedBox(
                  width: double.infinity,
                  child: Wrap(
                    alignment: WrapAlignment.spaceBetween,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    spacing: 8,
                    children: [
                      Wrap(
                        spacing: 8,
                        runSpacing: 8,
                        children: [
                          if (r.hasPrivacyNews)
                            PrivacyChip(
                              readable: r,
                              showRemote: remote,
                              loading: _imagesLoading,
                              onTap: () => _openPrivacy(r),
                            ),
                          if (offer)
                            TranslatePill(
                              from: r.language!,
                              to: into,
                              busy: _translating,
                              download: _pair == PairStatus.download,
                              bytes: _pairBytes,
                              progress: _progress,
                              phone: phone,
                              onTap: () => _translate(r, into),
                            ),
                        ],
                      ),
                      if (layout)
                        ViewSwitch(
                          original: _original != null,
                          phone: phone,
                          onChanged: (original) =>
                              original ? _showOriginal() : _showClean(),
                        ),
                    ],
                  ),
                ),
              ),
            AnimatedSize(
              duration: reduceMotion(context)
                  ? Duration.zero
                  : PiumaMotion.collapse,
              curve: PiumaMotion.curve,
              alignment: Alignment.topCenter,
              child: askImages
                  ? Padding(
                      // On the phone it takes the whole width, as the
                      // email under it does.
                      padding: EdgeInsetsDirectional.only(
                        start: phone ? 0 : widget.chipIndent,
                        top: PiumaSpace.s12,
                      ),
                      child: ImagesBar(
                        count: r.remoteImages,
                        sender: widget.row.sender,
                        phone: phone,
                        onLoad: () =>
                            _changeImages(() => r, () => _loadOnce = true),
                        onTrust: () => _trustSender(r),
                      ),
                    )
                  : const SizedBox(width: double.infinity),
            ),
            if (r.invite case final invite?) ...[
              const SizedBox(height: 18),
              InviteCard(
                invite: invite,
                source: widget.source,
                row: widget.row,
              ),
            ],
            const SizedBox(height: 22),
            if (_original case final original?)
              OriginalView(
                original: original,
                phone: MediaQuery.sizeOf(context).width < phoneWidth,
                onLink: (link, shown) => openLink(context, link, shown: shown),
                // No web view on this device after all: the clean view.
                onUnavailable: _showClean,
              )
            else ...[
              if (translation != null) ...[
                TranslatedBar(
                  from: r.language ?? '',
                  phone: phone,
                  onOriginal: () {
                    setState(() => _translation = null);
                    widget.onSubject?.call(null);
                    widget.onTranslation?.call(null);
                  },
                ),
                const SizedBox(height: 18),
              ],
              MessageBody(
                readable: quote < shown.blocks.length
                    ? shown.copyWith(blocks: shown.blocks.sublist(0, quote))
                    : shown,
                images: _images,
                showRemote: remote,
                article: widget.article,
                dateChip: !widget.source.features.value.foundDates
                    ? null
                    : (d) => FoundDateChip(
                        key: ValueKey(d.uid),
                        date: d,
                        source: widget.source,
                        row: widget.row,
                        now: widget.now,
                      ),
              ),
              if (quote < shown.blocks.length) ...[
                const SizedBox(height: 14),
                _QuoteToggle(
                  label: l.quotedTextHidden,
                  semanticLabel: l.showQuotedText,
                  onTap: () => setState(() => _quotesShown = true),
                ),
              ],
            ],
            if (r.attachments.isNotEmpty) ...[
              const SizedBox(height: 22),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  for (final a in r.attachments)
                    AttachmentChip(
                      name: a.name,
                      mime: a.mime,
                      busy: _saving.contains(a.part),
                      semanticLabel: l.attachmentLabel(
                        bidiArg(context, a.name),
                        fileSize(a.size, locale: locale),
                      ),
                      risk: riskNote(l, a),
                      onTap: () => _tap(r, a),
                    ),
                ],
              ),
            ],
          ],
        );
        return LinksAskFirst(ask: warning != null, child: column);
      },
    );
  }

  /// PDFs and pictures open in the preview, as from the Attachments board;
  /// other files are saved and opened.
  void _tap(Readable r, MailAttachment a) {
    if (!AttachPreview.shows(a)) {
      _open(a);
      return;
    }
    final row = widget.row;
    AttachPreview.open(
      context,
      source: widget.source,
      file: AttachedFile(row, a),
      photos: AttachPreview.isPicture(a)
          ? [
              for (final o in r.attachments)
                if (AttachPreview.isPicture(o)) AttachedFile(row, o),
            ]
          : const [],
      desktop: MediaQuery.sizeOf(context).width >= phoneWidth,
      now: widget.now,
      onDownload: (f) => _open(f.file),
    );
  }

  /// Saves an attachment in Downloads and opens it.
  Future<void> _open(MailAttachment a) async {
    final l = AppLocalizations.of(context);
    final messenger = ScaffoldMessenger.maybeOf(context);
    setState(() => _saving.add(a.part));
    void toast(String text) => messenger
      ?..clearSnackBars()
      ..showSnackBar(
        SnackBar(
          content: Text(text),
          behavior: SnackBarBehavior.floating,
          width: 360,
        ),
      );
    try {
      final path = await widget.source.saveAttachment(widget.row, a);
      toast(l.attachmentSaved(a.name));
      if (!mounted ||
          !await mayOpenFile(context, widget.source, widget.row, a, path)) {
        return;
      }
      await openLocalFile(path);
    } catch (_) {
      toast(l.attachmentNotSaved(a.name));
    } finally {
      if (mounted) setState(() => _saving.remove(a.part));
    }
  }
}
