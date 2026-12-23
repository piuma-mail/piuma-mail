import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';

import '../design/icons.dart';
import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';
import '../inbox/labels.dart';
import '../inbox/mailbox_actions.dart';
import '../l10n/app_localizations.dart';
import '../mail/mail_source.dart';
import '../widgets/button.dart';
import '../widgets/dialog.dart';
import '../widgets/switch.dart';
import '../widgets/route.dart';
import 'saving.dart';
import 'settings_screen.dart' show PhoneBack, SettingsHeader;
import '../widgets/bidi.dart';
import 'transfer_page.dart' show showExportFolder;

/// Settings › Organizing: the zone switches, the newsletters that archive
/// themselves, and every account's own folders with the labels. On the
/// phone the folders and labels are a row to their own page.
class OrganizingPage extends StatefulWidget {
  const OrganizingPage({
    super.key,
    required this.source,
    required this.zones,
    this.phone = false,
  });

  final MailSource source;

  /// The zone switches, first on the page.
  final Widget zones;
  final bool phone;

  @override
  State<OrganizingPage> createState() => _OrganizingPageState();
}

class _OrganizingPageState extends State<OrganizingPage> {
  Map<int, List<AccountFolder>> _folders = const {};
  List<MailLabel> _labels = const [];

  /// Read newsletters a week old leave for Archive.
  bool? _archiveNewsletters;

  /// Newsletters unopened for 30 days leave too, nightly, and how many did.
  ({bool on, int archived})? _unopened;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final archive = await widget.source.archiveReadNewsletters();
      final unopened = await widget.source.unopenedNewsletters();
      final folders = {
        for (final a in widget.source.accounts)
          a.id: await widget.source.folders(a.id),
      };
      final labels = await widget.source.labels();
      if (!mounted) return;
      setState(() {
        _labels = labels;
        _folders = folders;
        _archiveNewsletters = archive;
        _unopened = unopened;
      });
    } catch (_) {
      // The page shows what it has.
    }
  }

  Future<void> _toggleNewsletters(bool on) async {
    setState(() => _archiveNewsletters = on);
    final saved = await trySaving(
      context,
      () => widget.source.setArchiveReadNewsletters(on),
    );
    if (saved || !mounted || _archiveNewsletters != on) return;
    setState(() => _archiveNewsletters = !on);
  }

  Future<void> _toggleUnopened(bool on) async {
    void show(bool on) => setState(
      () => _unopened = (on: on, archived: _unopened?.archived ?? 0),
    );
    show(on);
    final saved = await trySaving(
      context,
      () => widget.source.setUnopenedNewsletters(on),
    );
    if (saved || !mounted || _unopened?.on != on) return;
    show(!on);
  }

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SettingsHeader(
          title: l.organizingTitle,
          subtitle: l.organizingSubtitle,
        ),
        const SizedBox(height: 28),
        widget.zones,
        const SizedBox(height: 32),
        _Heading(l.folderNewsletters),
        const SizedBox(height: 14),
        if (_archiveNewsletters case final on?)
          _NewsletterCard(
            pieces: [
              (l.newslettersReadWeek, false),
              ('  →  ', false),
              (l.newslettersDoArchive, true),
            ],
            enabled: on,
            meta: l.newslettersBuiltIn,
            onToggle: _toggleNewsletters,
          ),
        if (_unopened case final u?) ...[
          const SizedBox(height: 10),
          _NewsletterCard(
            pieces: [
              (l.newslettersUnopened, true),
              (l.newslettersUnopenedFor, false),
              (l.newslettersUnopenedDays, true),
              ('  →  ', false),
              (l.newslettersDoArchive, true),
            ],
            enabled: u.on,
            meta: l.newslettersNightly(u.archived),
            onToggle: _toggleUnopened,
          ),
        ],
        if (widget.phone) ...[
          const SizedBox(height: 32),
          _FoldersRow(
            folders: _folders.values.fold(0, (n, f) => n + f.length),
            labels: _labels.length,
            onTap: _openFolders,
          ),
        ] else ...[
          const SizedBox(height: 40),
          FoldersAndLabels(
            source: widget.source,
            folders: _folders,
            labels: _labels,
            onChanged: _load,
          ),
        ],
      ],
    );
  }

  /// The phone's "Folders & labels" row: the same list on its own page,
  /// with "‹ Organizing" back.
  Future<void> _openFolders() async {
    final l = AppLocalizations.of(context);
    await Navigator.of(context).push(
      PiumaRoute.of<void>(context, (context) {
        final c = PiumaTheme.of(context);
        return Scaffold(
          backgroundColor: c.surface,
          body: SafeArea(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                PhoneBack(
                  label: l.organizingTitle,
                  onTap: () => Navigator.of(context).pop(),
                ),
                Expanded(
                  child: SingleChildScrollView(
                    padding: const EdgeInsets.fromLTRB(20, 4, 20, 32),
                    child: FoldersAndLabels(
                      source: widget.source,
                      folders: _folders,
                      labels: _labels,
                      onChanged: _load,
                    ),
                  ),
                ),
              ],
            ),
          ),
        );
      }),
    );
    _load();
  }
}

/// A section's name on the page.
class _Heading extends StatelessWidget {
  const _Heading(this.text);
  final String text;

  @override
  Widget build(BuildContext context) => Semantics(
    header: true,
    child: Text(
      text,
      style: TextStyle(
        fontFamily: PiumaFonts.sans,
        fontSize: 17,
        fontWeight: FontWeight.w600,
        letterSpacing: -0.34,
        color: PiumaTheme.of(context).fg,
      ),
    ),
  );
}

/// One way newsletters archive themselves, as a sentence with its switch.
class _NewsletterCard extends StatelessWidget {
  const _NewsletterCard({
    required this.pieces,
    required this.enabled,
    required this.meta,
    required this.onToggle,
  });

  /// The sentence, piece by piece: plain words, and chips.
  final List<(String, bool)> pieces;
  final bool enabled;
  final String meta;
  final ValueChanged<bool> onToggle;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final sentence = pieces.map((p) => p.$1).join();
    return Container(
      decoration: BoxDecoration(
        color: c.surface,
        borderRadius: BorderRadius.circular(PiumaRadius.group),
        border: Border.all(color: c.line),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Expanded(
            // The switch says it.
            child: ExcludeSemantics(
              child: Padding(
                padding: const EdgeInsetsDirectional.fromSTEB(18, 14, 8, 14),
                child: AnimatedOpacity(
                  duration: reduceMotion(context)
                      ? Duration.zero
                      : PiumaMotion.theme,
                  curve: PiumaMotion.curve,
                  opacity: enabled ? 1 : 0.55,
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text.rich(
                        TextSpan(
                          children: [
                            for (final (text, chip) in pieces)
                              chip
                                  ? WidgetSpan(
                                      alignment: PlaceholderAlignment.middle,
                                      child: _Chip(text),
                                    )
                                  : TextSpan(
                                      text: text,
                                      style: text.contains('→')
                                          ? TextStyle(color: c.muted)
                                          : null,
                                    ),
                          ],
                        ),
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 15,
                          height: 1.9,
                          color: c.fg,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        meta,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 12.5,
                          color: c.muted,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
          Padding(
            padding: const EdgeInsetsDirectional.fromSTEB(8, 18 - 11, 18, 0),
            child: PiumaSwitch(
              value: enabled,
              label: '$sentence. $meta',
              onChanged: onToggle,
            ),
          ),
        ],
      ),
    );
  }
}

/// The words that matter in a sentence.
class _Chip extends StatelessWidget {
  const _Chip(this.text);
  final String text;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
      decoration: BoxDecoration(
        color: c.chip,
        borderRadius: BorderRadius.circular(6),
      ),
      child: Text(
        text,
        style: TextStyle(
          fontFamily: PiumaFonts.sans,
          fontSize: 15,
          height: 1.3,
          fontWeight: FontWeight.w500,
          color: c.fg,
        ),
      ),
    );
  }
}

/// One account's own folders, as on the board's right column, each with
/// how many emails it holds, and New folder to make one on the server.
/// "Folders & labels": every account's own folders, then the labels card.
/// Inline on the desktop; its own page on the phone.
class FoldersAndLabels extends StatefulWidget {
  const FoldersAndLabels({
    super.key,
    required this.source,
    required this.folders,
    required this.labels,
    required this.onChanged,
  });

  final MailSource source;
  final Map<int, List<AccountFolder>> folders;
  final List<MailLabel> labels;

  /// After a folder or label changed, so the page counts them again.
  final VoidCallback onChanged;

  @override
  State<FoldersAndLabels> createState() => _FoldersAndLabelsState();
}

class _FoldersAndLabelsState extends State<FoldersAndLabels> {
  late Map<int, List<AccountFolder>> _folders = widget.folders;
  late List<MailLabel> _labels = widget.labels;

  @override
  void didUpdateWidget(FoldersAndLabels old) {
    super.didUpdateWidget(old);
    if (widget.folders != old.folders) _folders = widget.folders;
    if (widget.labels != old.labels) _labels = widget.labels;
  }

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _Heading(l.foldersAndLabelsHeading),
        const SizedBox(height: 14),
        for (final (i, a) in widget.source.accounts.indexed) ...[
          if (i > 0) const SizedBox(height: 14),
          _AccountFolders(
            account: a,
            folders: _folders[a.id],
            create: (name) => _createFolder(a, name),
            reorder: (order) => _reorderFolders(a, order),
            onFolder: (f, at) => _folderMenu(a, f, at),
            onSpecial: () => _special(a),
          ),
        ],
        const SizedBox(height: 14),
        _LabelsCard(
          labels: _labels,
          onNew: () => _editLabel(null),
          onLabel: _editLabel,
        ),
      ],
    );
  }

  /// + Label, or a click on one: its name and color, or Delete.
  Future<void> _editLabel(MailLabel? label) async {
    await showLabelEditor(context, source: widget.source, label: label);
    final labels = await widget.source.labels();
    if (mounted) setState(() => _labels = labels);
    widget.onChanged();
  }

  /// Makes the folder on the account's server and lists it at once.
  Future<void> _createFolder(MailAccount a, String name) async {
    await widget.source.createFolder(a.id, name);
    final folders = await widget.source.folders(a.id);
    if (mounted) setState(() => _folders = {..._folders, a.id: folders});
    widget.onChanged();
  }

  /// A folder's More: Rename, Hide from lists (or Show in lists), Export
  /// folder and Delete folder, under [at].
  Future<void> _folderMenu(MailAccount a, AccountFolder f, Rect at) async {
    final l = AppLocalizations.of(context);
    final c = PiumaTheme.of(context);
    final phone = MediaQuery.sizeOf(context).width < 600;
    Widget menu(BuildContext menu) => Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final (i, (icon, label, color)) in [
          (PiumaIcon.pen, l.folderRename, c.fg),
          (
            f.subscribed ? PiumaIcon.lock : PiumaIcon.lockOpen,
            f.subscribed ? l.folderHide : l.folderShow,
            c.fg,
          ),
          (PiumaIcon.download, l.transferFolderExport, c.fg),
          (PiumaIcon.trash, l.folderDelete, c.danger),
        ].indexed)
          PiumaPressable(
            onTap: () => Navigator.of(menu).pop(i),
            semanticLabel: label,
            child: ExcludeSemantics(
              child: Container(
                constraints: BoxConstraints(minHeight: phone ? 48 : 36),
                padding: EdgeInsets.symmetric(
                  horizontal: phone ? 20 : 12,
                  vertical: 8,
                ),
                child: Row(
                  children: [
                    PiumaIconView(icon, size: 16, color: color),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Text(
                        label,
                        style: PiumaType.body.copyWith(color: color),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
      ],
    );
    final title = l.folderActions(bidiArg(context, f.name));
    final picked = phone
        ? await showPiumaSheet<int>(context, label: title, builder: menu)
        : await showPiumaPopover<int>(
            context,
            label: title,
            anchor: at,
            width: 240,
            end: true,
            builder: menu,
          );
    if (picked == null || !mounted) return;
    final source = widget.source;
    try {
      switch (picked) {
        case 0:
          final name = await askFolderName(context, name: f.name, phone: phone);
          if (name == null) return;
          await source.renameFolder(a.id, f.mailbox, name);
        case 1:
          await source.setFolderSubscribed(a.id, f.mailbox, !f.subscribed);
        case 2:
          await showExportFolder(
            context,
            source: source,
            account: a,
            folder: f,
            phone: phone,
          );
          return;
        case 3:
          final contents = source.folderContents(a.id, f.mailbox);
          final yes = await confirmDeleteFolder(
            context,
            name: f.name,
            emails: contents.emails,
            subfolders: contents.subfolders,
            protected: contents.protected,
            phone: phone,
          );
          if (!yes) return;
          await source.deleteFolder(a.id, f.mailbox);
      }
    } catch (_) {
      if (mounted) {
        ScaffoldMessenger.maybeOf(context)
            ?.showSnackBar(SnackBar(content: Text(l.folderChangeFailed)));
      }
    }
    final folders = await source.folders(a.id);
    if (mounted) setState(() => _folders = {..._folders, a.id: folders});
    widget.onChanged();
  }

  /// Which folder does which job for the account.
  Future<void> _special(MailAccount a) async {
    await showSpecialFolders(
      context,
      source: widget.source,
      account: a,
      phone: MediaQuery.sizeOf(context).width < 600,
    );
    final folders = await widget.source.folders(a.id);
    if (mounted) setState(() => _folders = {..._folders, a.id: folders});
    widget.onChanged();
  }

  /// Puts some sibling folders in the order they were dragged into, at
  /// once, and keeps it in the engine.
  Future<void> _reorderFolders(MailAccount a, List<String> order) async {
    final list = _folders[a.id];
    if (list == null) return;
    setState(
      () => _folders = {..._folders, a.id: withFolderOrder(list, order)},
    );
    await widget.source.setFolderOrder(a.id, order);
    widget.onChanged();
  }
}

/// The phone's row: "Folders & labels", how many
/// of each, and a chevron to their page.
class _FoldersRow extends StatelessWidget {
  const _FoldersRow({
    required this.folders,
    required this.labels,
    required this.onTap,
  });

  final int folders;
  final int labels;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final count = [
      l.foldersCount(folders),
      if (labels > 0) l.labelsCount(labels),
    ].join(' · ');
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: '${l.foldersAndLabelsHeading}, $count',
      child: Container(
        constraints: const BoxConstraints(minHeight: 52),
        padding: const EdgeInsets.symmetric(horizontal: 16),
        decoration: BoxDecoration(
          color: c.surface,
          borderRadius: BorderRadius.circular(PiumaRadius.group),
          border: Border.all(color: c.line),
        ),
        child: ExcludeSemantics(
          child: Row(
            children: [
              PiumaIconView(PiumaIcon.folder, size: 18, color: c.muted),
              const SizedBox(width: 12),
              Expanded(
                child: Text(
                  l.foldersAndLabelsHeading,
                  style: PiumaType.body.copyWith(color: c.fg),
                ),
              ),
              Text(count, style: PiumaType.small.copyWith(color: c.muted)),
              const SizedBox(width: 12),
              PiumaIconView(PiumaIcon.chevronRight, size: 16, color: c.muted),
            ],
          ),
        ),
      ),
    );
  }
}

class _AccountFolders extends StatefulWidget {
  const _AccountFolders({
    required this.account,
    required this.folders,
    required this.create,
    required this.reorder,
    this.onFolder,
    this.onSpecial,
  });
  final MailAccount account;
  final List<AccountFolder>? folders;
  final Future<void> Function(String name) create;

  /// A folder's More, under its button.
  final void Function(AccountFolder folder, Rect at)? onFolder;

  /// "Special folders": which folder does which job.
  final VoidCallback? onSpecial;

  /// Some sibling folders, in their new order.
  final Future<void> Function(List<String> order) reorder;

  @override
  State<_AccountFolders> createState() => _AccountFoldersState();
}

class _AccountFoldersState extends State<_AccountFolders> {
  final _name = TextEditingController();
  bool _adding = false;
  bool _busy = false;
  bool _failed = false;

  /// The folder being dragged, and the list as it would be if dropped now.
  AccountFolder? _moving;
  List<AccountFolder>? _preview;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  void _toggle() => setState(() {
    _adding = !_adding;
    _failed = false;
    _name.clear();
  });

  Future<void> _create() async {
    final name = _name.text.trim();
    if (name.isEmpty || _busy) return;
    setState(() {
      _busy = true;
      _failed = false;
    });
    try {
      await widget.create(name);
      if (mounted) setState(() => _adding = false);
    } catch (_) {
      if (mounted) setState(() => _failed = true);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final account = widget.account;
    final list = _preview ?? widget.folders;
    final text = TextStyle(
      fontFamily: PiumaFonts.sans,
      fontSize: PiumaFontSize.medium,
      color: c.fg,
    );
    return Container(
      clipBehavior: Clip.antiAlias,
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(PiumaRadius.group),
      ),
      foregroundDecoration: BoxDecoration(
        borderRadius: BorderRadius.circular(PiumaRadius.group),
        border: Border.all(color: c.line),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Container(
            color: c.bg,
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
            child: Row(
              children: [
                Container(
                  width: 9,
                  height: 9,
                  decoration: BoxDecoration(
                    color: account.color,
                    shape: BoxShape.circle,
                  ),
                ),
                const SizedBox(width: 10),
                Text(
                  account.name,
                  style: text.copyWith(fontWeight: FontWeight.w600),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Text(
                    account.email,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: text.copyWith(fontSize: 13, color: c.muted),
                  ),
                ),
                const SizedBox(width: 6),
                _NewFolder(label: l.newFolder, onTap: _toggle),
              ],
            ),
          ),
          if (list != null && list.isEmpty)
            _line(c, Text(l.foldersNone, style: text.copyWith(color: c.muted))),
          if (widget.onSpecial case final special?)
            PiumaPressable(
              onTap: special,
              semanticLabel: l.specialFolders,
              child: ExcludeSemantics(
                child: _line(
                  c,
                  Row(
                    children: [
                      PiumaIconView(
                        PiumaIcon.sliders,
                        size: 15,
                        color: c.muted,
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          l.specialFolders,
                          style: text.copyWith(color: c.accentText),
                        ),
                      ),
                      PiumaIconView(
                        PiumaIcon.chevronRight,
                        size: 14,
                        color: c.muted,
                      ),
                    ],
                  ),
                ),
              ),
            ),
          for (final f in list ?? const <AccountFolder>[])
            _folderLine(c, l, text, f, list!),
          if (_adding)
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
              decoration: BoxDecoration(
                border: Border(top: BorderSide(color: c.line)),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Expanded(
                        child: Semantics(
                          label: l.newFolderName,
                          textField: true,
                          child: TextField(
                            controller: _name,
                            autofocus: true,
                            onSubmitted: (_) => _create(),
                            style: text,
                            cursorColor: c.accent,
                            decoration: InputDecoration(
                              isDense: true,
                              filled: true,
                              fillColor: c.surface,
                              contentPadding: const EdgeInsets.symmetric(
                                horizontal: 10,
                                vertical: 7,
                              ),
                              enabledBorder: OutlineInputBorder(
                                borderRadius: BorderRadius.circular(
                                  PiumaRadius.field,
                                ),
                                borderSide: BorderSide(color: c.accent),
                              ),
                              focusedBorder: OutlineInputBorder(
                                borderRadius: BorderRadius.circular(
                                  PiumaRadius.field,
                                ),
                                borderSide: BorderSide(color: c.accent),
                              ),
                            ),
                          ),
                        ),
                      ),
                      const SizedBox(width: 8),
                      PiumaButton(
                        label: l.create,
                        size: PiumaButtonSize.compact,
                        onPressed: _busy ? null : _create,
                      ),
                      const SizedBox(width: 8),
                      PiumaButton(
                        label: l.cancel,
                        kind: PiumaButtonKind.tertiary,
                        size: PiumaButtonSize.compact,
                        onPressed: _toggle,
                      ),
                    ],
                  ),
                  if (_failed) ...[
                    const SizedBox(height: 8),
                    Text(
                      l.newFolderFailed,
                      style: PiumaType.body.copyWith(
                        fontSize: 13,
                        color: c.danger,
                      ),
                    ),
                  ],
                ],
              ),
            ),
        ],
      ),
    );
  }

  /// One step up or down among its siblings, for assistive technology.
  void _step(AccountFolder f, List<AccountFolder> list, int by) {
    final order = [for (final s in folderSiblings(list, f)) s.mailbox];
    final i = order.indexOf(f.mailbox) + by;
    if (i < 0 || i >= order.length) return;
    order
      ..remove(f.mailbox)
      ..insert(i, f.mailbox);
    widget.reorder(order);
  }

  /// Whether [f] is [_moving] or one of its subfolders.
  bool _inMoving(AccountFolder f, List<AccountFolder> list) {
    final moving = _moving;
    if (moving == null) return false;
    final at = list.indexOf(moving);
    final i = list.indexOf(f);
    if (at < 0 || i < at) return false;
    for (var j = at + 1; j <= i; j++) {
      if (list[j].depth <= moving.depth) return false;
    }
    return true;
  }

  /// A folder's line: the grip to drag it among its siblings (with its
  /// subfolders), its name and how many emails it holds.
  Widget _folderLine(
    PiumaColors c,
    AppLocalizations l,
    TextStyle text,
    AccountFolder f,
    List<AccountFolder> list,
  ) {
    final key = GlobalObjectKey(f);
    final siblings = folderSiblings(list, f);
    final i = siblings.indexOf(f);
    Widget content(bool grabbed) => Row(
      children: [
        SizedBox(width: 16.0 * f.depth),
        Container(
          width: 24,
          height: 32,
          alignment: Alignment.center,
          child: PiumaIconView(
            PiumaIcon.grip,
            size: 14,
            color: grabbed ? c.fg : c.muted,
          ),
        ),
        const SizedBox(width: 8),
        PiumaIconView(PiumaIcon.folder, size: 15, color: c.muted),
        const SizedBox(width: 8),
        Expanded(
          child: Text(
            safeBidi(f.name),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: text.copyWith(color: f.selectable ? c.fg : c.muted),
          ),
        ),
        if (!f.subscribed)
          Padding(
            padding: const EdgeInsetsDirectional.only(end: 8),
            child: Text(
              l.folderHidden,
              style: text.copyWith(fontSize: 12, color: c.muted),
            ),
          ),
        if (f.selectable)
          Text(
            '${f.total}',
            style: PiumaType.mono.copyWith(fontSize: 12, color: c.muted),
          ),
        if (widget.onFolder case final more? when !grabbed)
          Builder(
            builder: (button) => PiumaPressable(
              onTap: () {
                final box = button.findRenderObject()! as RenderBox;
                more(f, box.localToGlobal(Offset.zero) & box.size);
              },
              semanticLabel: l.folderActions(bidiArg(context, f.name)),
              child: SizedBox.square(
                dimension: 32,
                child: Center(
                  child: PiumaIconView(
                    PiumaIcon.more,
                    size: 16,
                    color: c.muted,
                  ),
                ),
              ),
            ),
          ),
      ],
    );
    final moving = _moving;
    Offset anchor(Draggable<Object> _, BuildContext _, Offset position) =>
        (key.currentContext!.findRenderObject()! as RenderBox).globalToLocal(
          position,
        );
    void started() => setState(() {
      _moving = f;
      _preview = widget.folders;
    });
    // Wherever it is let go, it stays where the list already shows it.
    void ended(DraggableDetails _) {
      if (!mounted) return;
      final moved = _moving;
      final shown = _preview;
      setState(() {
        _moving = null;
        _preview = null;
      });
      final was = widget.folders;
      if (moved == null || shown == null || was == null) return;
      final order = [for (final s in folderSiblings(shown, moved)) s.mailbox];
      final before = [for (final s in folderSiblings(was, moved)) s.mailbox];
      if (order.join('\n') != before.join('\n')) widget.reorder(order);
    }

    final feedback = Builder(
      builder: (_) {
        final box = key.currentContext?.findRenderObject() as RenderBox?;
        return Container(
          width: box?.size.width,
          height: 40,
          padding: const EdgeInsetsDirectional.fromSTEB(6, 0, 14, 0),
          decoration: BoxDecoration(
            color: c.surface,
            borderRadius: BorderRadius.circular(PiumaRadius.field),
            border: Border.all(color: c.line),
            boxShadow: [
              BoxShadow(
                color: c.shadow.withValues(alpha: 0.14),
                blurRadius: 24,
                offset: const Offset(0, 8),
              ),
            ],
          ),
          child: DefaultTextStyle(style: text, child: content(true)),
        );
      },
    );
    final gap = SizedBox(width: 24 + 16.0 * f.depth, height: 32);
    // The scroll takes a touch that moves at once, so a finger holds the
    // grip first; a mouse drags it straight away.
    final drag = LongPressDraggable<AccountFolder>(
      data: f,
      axis: Axis.vertical,
      dragAnchorStrategy: anchor,
      hitTestBehavior: HitTestBehavior.opaque,
      onDragStarted: started,
      onDragEnd: ended,
      feedback: feedback,
      childWhenDragging: gap,
      child: Draggable<AccountFolder>(
        data: f,
        axis: Axis.vertical,
        dragAnchorStrategy: anchor,
        hitTestBehavior: HitTestBehavior.opaque,
        onDragStarted: started,
        onDragEnd: ended,
        feedback: feedback,
        childWhenDragging: gap,
        child: gap,
      ),
    );
    final grip = Semantics(
      label: l.folderReorder(bidiArg(context, f.name)),
      customSemanticsActions: {
        if (i > 0)
          CustomSemanticsAction(label: l.folderMoveUp): () =>
              _step(f, list, -1),
        if (i < siblings.length - 1)
          CustomSemanticsAction(label: l.folderMoveDown): () =>
              _step(f, list, 1),
      },
      child: MouseRegion(
        cursor: moving == null
            ? SystemMouseCursors.grab
            : SystemMouseCursors.grabbing,
        child: drag,
      ),
    );
    // Over a sibling, the dragged folder takes its place at once, so the
    // list always shows where it will land.
    return DragTarget<AccountFolder>(
      key: ValueKey(f.mailbox),
      onWillAcceptWithDetails: (d) => siblings.contains(d.data),
      onMove: (d) {
        if (d.data == f || !siblings.contains(d.data)) return;
        final order = [for (final s in siblings) s.mailbox]
          ..remove(d.data.mailbox)
          ..insert(siblings.indexOf(f), d.data.mailbox);
        setState(() => _preview = withFolderOrder(list, order));
      },
      builder: (context, _, _) => Container(
        key: key,
        height: 40,
        padding: const EdgeInsetsDirectional.fromSTEB(6, 0, 14, 0),
        decoration: BoxDecoration(
          border: Border(top: BorderSide(color: c.line)),
        ),
        child: Opacity(
          opacity: _inMoving(f, list) ? 0.4 : 1,
          child: Stack(
            alignment: AlignmentDirectional.centerStart,
            children: [
              content(false),
              PositionedDirectional(start: 0, top: 4, bottom: 4, child: grip),
            ],
          ),
        ),
      ),
    );
  }

  Widget _line(PiumaColors c, Widget child) => Container(
    height: 40,
    padding: const EdgeInsets.symmetric(horizontal: 14),
    decoration: BoxDecoration(
      border: Border(top: BorderSide(color: c.line)),
    ),
    alignment: AlignmentDirectional.centerStart,
    child: child,
  );
}

/// The labels card under the accounts' folders (`LabelsToApprove`,
/// section 3): "Labels · shared across all accounts" and + Label; a
/// click on a label renames it, changes its color or deletes it.
class _LabelsCard extends StatelessWidget {
  const _LabelsCard({
    required this.labels,
    required this.onNew,
    required this.onLabel,
  });

  final List<MailLabel> labels;
  final VoidCallback onNew;
  final ValueChanged<MailLabel> onLabel;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final text = TextStyle(
      fontFamily: PiumaFonts.sans,
      fontSize: PiumaFontSize.medium,
      color: c.fg,
    );
    Widget line(Widget child) => Container(
      height: 40,
      padding: const EdgeInsets.symmetric(horizontal: 14),
      decoration: BoxDecoration(
        border: Border(top: BorderSide(color: c.line)),
      ),
      alignment: AlignmentDirectional.centerStart,
      child: child,
    );
    return Container(
      clipBehavior: Clip.antiAlias,
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(PiumaRadius.group),
      ),
      foregroundDecoration: BoxDecoration(
        borderRadius: BorderRadius.circular(PiumaRadius.group),
        border: Border.all(color: c.line),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Container(
            color: c.bg,
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
            child: Row(
              children: [
                PiumaIconView(PiumaIcon.tag, size: 15, color: c.fg),
                const SizedBox(width: 10),
                Text(
                  l.labelsCardTitle,
                  style: text.copyWith(fontWeight: FontWeight.w600),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Text(
                    l.labelsCardDetail,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: text.copyWith(fontSize: 13, color: c.muted),
                  ),
                ),
                const SizedBox(width: 6),
                _NewFolder(label: l.labelAction, onTap: onNew),
              ],
            ),
          ),
          if (labels.isEmpty)
            line(Text(l.labelsNone, style: text.copyWith(color: c.muted))),
          for (final x in labels)
            PiumaPressable(
              onTap: () => onLabel(x),
              semanticLabel: x.name,
              child: line(
                Row(
                  children: [
                    LabelPill(label: x),
                    const Spacer(),
                    if (x.count > 0)
                      Text(
                        l.labelEmails(x.count),
                        style: text.copyWith(fontSize: 13, color: c.muted),
                      ),
                  ],
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// "+ New folder" in the account's header: accent text, no fill.
class _NewFolder extends StatelessWidget {
  const _NewFolder({required this.label, required this.onTap});
  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Semantics(
      button: true,
      child: GestureDetector(
        onTap: onTap,
        behavior: HitTestBehavior.opaque,
        child: MouseRegion(
          cursor: SystemMouseCursors.click,
          child: Container(
            height: 28,
            padding: const EdgeInsets.symmetric(horizontal: 8),
            alignment: Alignment.center,
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                PiumaIconView(PiumaIcon.plus, size: 14, color: c.accentText),
                const SizedBox(width: 4),
                Text(
                  label,
                  style: PiumaType.body.copyWith(
                    fontSize: 13,
                    fontWeight: FontWeight.w500,
                    color: c.accentText,
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
