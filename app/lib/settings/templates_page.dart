import 'dart:async';

import 'package:flutter/material.dart';

import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';
import '../l10n/app_localizations.dart';
import '../mail/mail_source.dart';
import '../widgets/button.dart';
import '../widgets/load_failed.dart';
import '../widgets/text_field.dart';
import 'saving.dart';
import 'settings_screen.dart' show SettingsHeader;
import '../widgets/bidi.dart';

/// Settings › Templates, as on `FeaturesToApprove`: the templates behind
/// compose's "/", each with its subject, New template, and the one picked
/// open under the list, saved as it is typed.
class TemplatesPage extends StatefulWidget {
  const TemplatesPage({
    super.key,
    required this.source,
    this.phone = false,
    this.embedded = false,
  });

  final MailSource source;
  final bool phone;

  /// Under the signatures in Writing on the phone: a small heading
  /// instead of the page's title.
  final bool embedded;

  @override
  State<TemplatesPage> createState() => _TemplatesPageState();
}

class _TemplatesPageState extends State<TemplatesPage> {
  List<MailTemplate>? _templates;
  int? _open;
  final _name = TextEditingController();
  final _text = TextEditingController();
  Timer? _saveTimer;

  /// The list couldn't be read; what was shown before stays.
  bool _failed = false;

  /// Templates whose last save failed: their text stays on the page, which
  /// says it isn't saved.
  final _unsaved = <int>{};

  /// Saves are numbered: only a template's last one says how it ended.
  int _saves = 0;
  final _lastSave = <int, int>{};

  /// Who to tell, and in what words, when a save on the way out fails.
  ScaffoldMessengerState? _messenger;
  String _notSaved = '';

  /// Writing into the fields from code, not from the person.
  bool _filling = false;

  /// The name for a template left nameless; kept for saves on the way out.
  String _untitled = '';

  static const _saveDelay = Duration(milliseconds: 500);

  MailTemplate? get _current =>
      _templates?.where((t) => t.id == _open).firstOrNull;

  @override
  void initState() {
    super.initState();
    _name.addListener(_typed);
    _text.addListener(_typed);
    _load();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _messenger = ScaffoldMessenger.maybeOf(context);
    _notSaved = AppLocalizations.of(context).settingNotSaved;
  }

  @override
  void dispose() {
    _flush();
    _name.dispose();
    _text.dispose();
    super.dispose();
  }

  Future<void> _load({int? open}) async {
    _flush();
    final List<MailTemplate> templates;
    try {
      templates = await widget.source.templates();
    } catch (_) {
      if (mounted) setState(() => _failed = true);
      return;
    }
    if (!mounted) return;
    // Words not kept yet stay as typed.
    final typing = _saveTimer?.isActive ?? false;
    final typed = {
      for (final t in _templates ?? const <MailTemplate>[])
        if (_unsaved.contains(t.id) || (typing && t.id == _open)) t.id: t,
    };
    setState(() {
      _failed = false;
      _templates = [for (final t in templates) typed[t.id] ?? t];
      _pick(open ?? _open ?? templates.firstOrNull?.id);
    });
  }

  void _pick(int? id) {
    _flush();
    _open = id;
    final t = _current;
    _filling = true;
    _name.text = t?.name ?? '';
    _text.text = t?.body ?? '';
    _filling = false;
  }

  void _typed() {
    final t = _current;
    if (_filling || t == null) return;
    if (_name.text == t.name && _text.text == t.body) return;
    final edited = t.copyWith(name: _name.text, body: _text.text);
    setState(() {
      _templates = [for (final x in _templates!) x.id == t.id ? edited : x];
    });
    _saveTimer?.cancel();
    _saveTimer = Timer(_saveDelay, _saveNow);
  }

  /// Saves the open template now if a save is waiting.
  void _flush() {
    if (!(_saveTimer?.isActive ?? false)) return;
    _saveTimer!.cancel();
    _saveNow();
  }

  void _saveNow() {
    final t = _current;
    if (t == null) return;
    unawaited(_save(t));
  }

  Future<void> _save(MailTemplate t) async {
    final name = t.name.trim().isEmpty ? _untitled : t.name.trim();
    final turn = _lastSave[t.id] = ++_saves;
    var saved = true;
    try {
      await widget.source.saveTemplate(t.copyWith(name: name));
    } catch (_) {
      saved = false;
    }
    if (turn != _lastSave[t.id]) return;
    if (!mounted) {
      if (!saved) settingsNotice(_messenger, _notSaved);
      return;
    }
    setState(() => saved ? _unsaved.remove(t.id) : _unsaved.add(t.id));
  }

  Future<void> _new() async {
    final l = AppLocalizations.of(context);
    _flush();
    int? id;
    final added = await trySaving(context, () async {
      id = await widget.source.saveTemplate(
        MailTemplate(name: l.templateUntitled),
      );
    });
    if (added) await _load(open: id);
  }

  Future<void> _delete(MailTemplate t) async {
    _flush();
    if (!await trySaving(context, () => widget.source.deleteTemplate(t.id))) {
      return;
    }
    if (!mounted) return;
    setState(() {
      _open = null;
      _unsaved.remove(t.id);
    });
    await _load(open: _templates?.where((x) => x.id != t.id).firstOrNull?.id);
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    _untitled = l.templateUntitled;
    final templates = _templates;
    final current = _current;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (widget.embedded) ...[
          Semantics(
            header: true,
            child: Text(
              l.templatesTitle,
              style: TextStyle(
                fontFamily: PiumaFonts.sans,
                fontSize: 13,
                fontWeight: FontWeight.w500,
                color: c.muted,
              ),
            ),
          ),
          const SizedBox(height: 10),
        ] else ...[
          SettingsHeader(
            title: l.templatesTitle,
            subtitle: l.templatesSubtitle,
          ),
          const SizedBox(height: 24),
        ],
        if (_failed) ...[
          LoadFailed(
            text: l.templatesFailed,
            onRetry: _load,
            phone: widget.phone,
          ),
          const SizedBox(height: 20),
        ],
        if (templates != null) ...[
          Container(
            clipBehavior: Clip.antiAlias,
            decoration: BoxDecoration(
              border: Border.all(color: c.line),
              borderRadius: BorderRadius.circular(PiumaRadius.card),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                for (final t in templates)
                  _TemplateRow(
                    template: t,
                    open: t.id == _open,
                    phone: widget.phone,
                    onTap: () => setState(() => _pick(t.id)),
                  ),
                PiumaPressable(
                  onTap: _new,
                  semanticLabel: l.templatesNew,
                  child: Container(
                    height: widget.phone ? 52 : 44,
                    padding: const EdgeInsets.symmetric(horizontal: 14),
                    alignment: AlignmentDirectional.centerStart,
                    child: ExcludeSemantics(
                      child: Text(
                        l.templatesNew,
                        style: PiumaType.body.copyWith(
                          fontWeight: FontWeight.w500,
                          color: c.accentText,
                        ),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
          if (templates.isEmpty) ...[
            const SizedBox(height: 12),
            Text(
              l.templatesNone,
              style: PiumaType.small.copyWith(color: c.muted),
            ),
          ],
        ],
        if (current != null) ...[
          const SizedBox(height: 20),
          PiumaTextField(
            key: ValueKey('name-${current.id}'),
            label: l.templateNameLabel,
            controller: _name,
          ),
          const SizedBox(height: 14),
          _TextBox(
            key: ValueKey('text-${current.id}'),
            label: l.templateTextLabel,
            controller: _text,
          ),
          const SizedBox(height: 10),
          Row(
            children: [
              Expanded(
                child: _unsaved.contains(current.id)
                    ? Semantics(
                        liveRegion: true,
                        child: Text(
                          l.templateNotSaved,
                          style: PiumaType.small.copyWith(color: c.warn),
                        ),
                      )
                    : Text(
                        l.templateSavedAsYouType,
                        style: PiumaType.small.copyWith(color: c.muted),
                      ),
              ),
              if (_unsaved.contains(current.id)) ...[
                const SizedBox(width: PiumaSpace.s12),
                PiumaButton(
                  label: l.tryAgain,
                  kind: PiumaButtonKind.secondary,
                  size: widget.phone
                      ? PiumaButtonSize.touch
                      : PiumaButtonSize.compact,
                  onPressed: _saveNow,
                ),
                const SizedBox(width: PiumaSpace.s12),
              ],
              PiumaPressable(
                onTap: () => _delete(current),
                semanticLabel: l.actionDelete,
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 4,
                    vertical: 8,
                  ),
                  child: ExcludeSemantics(
                    child: Text(
                      l.actionDelete,
                      style: PiumaType.body.copyWith(color: c.danger),
                    ),
                  ),
                ),
              ),
            ],
          ),
        ],
        const SizedBox(height: 40),
      ],
    );
  }
}

/// One template in the list: its name, and its subject under it.
class _TemplateRow extends StatelessWidget {
  const _TemplateRow({
    required this.template,
    required this.open,
    required this.phone,
    required this.onTap,
  });

  final MailTemplate template;
  final bool open;
  final bool phone;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final subject = template.subject.trim();
    final line = subject.isEmpty
        ? l.templateNoSubject
        : l.templateSubjectLine(bidiArg(context, subject));
    final instant = reduceMotion(context);
    return Semantics(
      selected: open,
      child: PiumaPressable(
        onTap: onTap,
        semanticLabel: '${template.name}, $line',
        child: AnimatedContainer(
          duration: instant ? Duration.zero : PiumaMotion.press,
          curve: PiumaMotion.curve,
          padding: EdgeInsets.symmetric(
            horizontal: 14,
            vertical: phone ? 14 : 12,
          ),
          decoration: BoxDecoration(
            color: open ? c.soft : c.soft.withValues(alpha: 0),
            border: Border(bottom: BorderSide(color: c.line)),
          ),
          child: ExcludeSemantics(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  template.name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: PiumaType.body.copyWith(
                    fontWeight: FontWeight.w600,
                    color: c.fg,
                  ),
                ),
                Text(
                  line,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: PiumaType.small.copyWith(color: c.muted),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// A labeled box of several lines, bordered like [PiumaTextField].
class _TextBox extends StatefulWidget {
  const _TextBox({super.key, required this.label, required this.controller});

  final String label;
  final TextEditingController controller;

  @override
  State<_TextBox> createState() => _TextBoxState();
}

class _TextBoxState extends State<_TextBox> {
  final _focus = FocusNode();

  @override
  void initState() {
    super.initState();
    _focus.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final focused = _focus.hasFocus;
    final instant = reduceMotion(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          widget.label,
          style: TextStyle(
            fontSize: 13,
            fontWeight: FontWeight.w500,
            color: c.muted,
          ),
        ),
        const SizedBox(height: 6),
        AnimatedContainer(
          duration: instant ? Duration.zero : PiumaMotion.press,
          curve: PiumaMotion.curve,
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          decoration: BoxDecoration(
            color: c.surface,
            borderRadius: BorderRadius.circular(PiumaRadius.button),
            border: Border.all(color: focused ? c.accent : c.line),
          ),
          child: Semantics(
            label: widget.label,
            textField: true,
            child: TextField(
              controller: widget.controller,
              focusNode: _focus,
              minLines: 3,
              maxLines: 10,
              keyboardType: TextInputType.multiline,
              cursorColor: c.accent,
              style: PiumaType.body.copyWith(height: 1.5, color: c.fg),
              decoration: const InputDecoration.collapsed(hintText: null),
            ),
          ),
        ),
      ],
    );
  }
}
