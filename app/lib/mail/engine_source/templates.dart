part of '../engine_source.dart';

/// Templates and signatures.
mixin _EngineTemplates on _EngineState {
  @override
  Future<List<MailTemplate>> templates() async => [
    for (final t in tpl.templates())
      MailTemplate(id: t.id, name: t.name, subject: t.subject, body: t.body),
  ];

  @override
  Future<int> saveTemplate(MailTemplate template) async {
    try {
      return tpl.saveTemplate(
        template: tpl.MailTemplate(
          id: template.id,
          name: template.name,
          subject: template.subject,
          body: template.body,
        ),
      );
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<void> deleteTemplate(int id) async {
    tpl.deleteTemplate(id: id);
    _changes.add(null);
  }

  @override
  Future<void> templateUsed(int id) async => tpl.templateUsed(id: id);

  @override
  Future<List<MailSignature>> signatures() async => [
    for (final s in engine.signatures())
      MailSignature(
        id: s.id,
        accountId: s.accountId,
        label: s.label,
        template: SignatureTemplate.values.byName(s.template.name),
        name: s.name,
        role: s.role,
        company: s.company,
        phone: s.phone,
        website: s.website,
        accent: SignatureAccent.values.byName(s.accent.name),
        logo: s.logo,
        forNew: s.forNew,
        forReplies: s.forReplies,
      ),
  ];

  @override
  Future<int> saveSignature(MailSignature s) async {
    final id = engine.saveSignature(
      signature: engine.SignatureInfo(
        id: s.id,
        accountId: s.accountId,
        label: s.label,
        template: engine.SignatureTemplate.values.byName(s.template.name),
        name: s.name,
        role: s.role,
        company: s.company,
        phone: s.phone,
        website: s.website,
        accent: engine.SignatureAccent.values.byName(s.accent.name),
        logo: s.logo,
        forNew: s.forNew,
        forReplies: s.forReplies,
      ),
    );
    _changes.add(null);
    return id;
  }

  @override
  Future<void> deleteSignature(int id) async {
    engine.deleteSignature(id: id);
    _changes.add(null);
  }

  @override
  Future<Uint8List> shrinkLogo(Uint8List data) async {
    try {
      return engine.shrinkSignatureLogo(data: data);
    } on engine.EngineError catch (e) {
      throw LogoException(
        e.kind == engine.ErrorKind.tooBig
            ? LogoError.tooBig
            : LogoError.notAnImage,
      );
    }
  }
}
