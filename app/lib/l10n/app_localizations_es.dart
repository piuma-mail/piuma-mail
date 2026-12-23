// ignore: unused_import
import 'package:intl/intl.dart' as intl;

import 'app_localizations.dart';

// ignore_for_file: type=lint

/// The translations for Spanish Castilian (`es`).
class AppLocalizationsEs extends AppLocalizations {
  AppLocalizationsEs([String locale = 'es']) : super(locale);

  @override
  String get themeLight => 'Claro';

  @override
  String get themeDark => 'Oscuro';

  @override
  String get catalogSubtitle => 'Catálogo de componentes · Fase 0';

  @override
  String get sectionColors => 'Colores';

  @override
  String get sectionTypography => 'Tipografía';

  @override
  String get sectionButtons => 'Botones';

  @override
  String get sectionFilters => 'Filtros';

  @override
  String get sectionMessageRows => 'Filas de mensajes';

  @override
  String get colorBackground => 'Fondo';

  @override
  String get colorSurface => 'Superficie';

  @override
  String get colorText => 'Texto';

  @override
  String get colorSecondary => 'Secundario';

  @override
  String get colorAccent => 'Acento';

  @override
  String get colorSoft => 'Suave';

  @override
  String get colorSuccess => 'Éxito';

  @override
  String get colorWarning => 'Aviso';

  @override
  String get colorDanger => 'Peligro';

  @override
  String get typeDisplay => 'Display';

  @override
  String get typeTitle => 'Título';

  @override
  String get typeSubtitle => 'Subtítulo';

  @override
  String get typeBody => 'Cuerpo';

  @override
  String get typeSmall => 'Pequeño';

  @override
  String get typeMono => 'Mono';

  @override
  String get actionSend => 'Enviar';

  @override
  String get actionSnooze => 'Posponer';

  @override
  String get actionReply => 'Responder';

  @override
  String get actionDelete => 'Eliminar';

  @override
  String get actionDisabled => 'Desactivado';

  @override
  String get filterUnread => 'No leídos';

  @override
  String get filterAttachments => 'Con adjuntos';

  @override
  String get filterPeople => 'Solo personas';

  @override
  String get messageUnread => 'No leído';

  @override
  String get compose => 'Redactar';

  @override
  String get unifiedInbox => 'Bandeja unificada';

  @override
  String get accounts => 'Cuentas';

  @override
  String get addAccount => 'Añadir una cuenta';

  @override
  String get inbox => 'Bandeja de entrada';

  @override
  String downloading(String done, String total) {
    return 'Descargando $done de $total';
  }

  @override
  String get offline => 'Sin conexión · reintentando';

  @override
  String get signInFailed => 'Una cuenta necesita de nuevo su contraseña';

  @override
  String inboxSummary(int accounts, int unread) {
    String _temp0 = intl.Intl.pluralLogic(
      accounts,
      locale: localeName,
      other: '$accounts cuentas',
      one: '1 cuenta',
    );
    String _temp1 = intl.Intl.pluralLogic(
      unread,
      locale: localeName,
      other: '$unread sin leer',
      zero: 'todo leído',
    );
    return '$_temp0 · $_temp1';
  }

  @override
  String get nothingSelected => 'Elige un mensaje para leerlo.';

  @override
  String get noSubject => '(sin asunto)';

  @override
  String get couldNotLoadMessage =>
      'No se pudo descargar este mensaje. Comprueba la conexión e inténtalo de nuevo.';

  @override
  String get loading => 'Cargando…';

  @override
  String toYouToday(String time) {
    return 'para ti · hoy a las $time';
  }

  @override
  String toYouYesterday(String time) {
    return 'para ti · ayer a las $time';
  }

  @override
  String toYouOn(String date, String time) {
    return 'para ti · $date a las $time';
  }

  @override
  String get sectionToday => 'Hoy';

  @override
  String get sectionYesterday => 'Ayer';

  @override
  String get sectionThisWeek => 'Esta semana';

  @override
  String get sectionThisMonth => 'Este mes';

  @override
  String get sectionOlder => 'Más antiguos';

  @override
  String get emailAddress => 'Dirección de correo';

  @override
  String get password => 'Contraseña';

  @override
  String notificationNotices(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count avisos',
      one: '1 aviso',
    );
    return '$_temp0';
  }

  @override
  String get show => 'Mostrar';

  @override
  String get hide => 'Ocultar';

  @override
  String get imapServer => 'Servidor IMAP';

  @override
  String get port => 'Puerto';

  @override
  String get security => 'Seguridad';

  @override
  String get accountName => 'Nombre de la cuenta';

  @override
  String get accountColor => 'Color de la cuenta';

  @override
  String get color => 'Color';

  @override
  String get connect => 'Conectar';

  @override
  String get connecting => 'Conectando…';

  @override
  String get notNow => 'Ahora no';

  @override
  String get enterToConnect => 'para conectar';

  @override
  String get errorWrongPassword =>
      'El servidor no aceptó esta dirección y contraseña. Si tu proveedor usa contraseñas de aplicación, crea una y úsala aquí.';

  @override
  String get errorUnreachable =>
      'No se pudo contactar con el servidor. Comprueba el nombre del servidor, el puerto y tu conexión.';

  @override
  String get errorInsecure =>
      'No se pudo establecer una conexión segura con el servidor. Comprueba el nombre del servidor y la seguridad.';

  @override
  String get errorKeychain =>
      'No se pudo guardar la contraseña en el llavero del sistema.';

  @override
  String get errorOther => 'Algo salió mal al conectar. Inténtalo de nuevo.';

  @override
  String get yourAccounts => 'Tus cuentas';

  @override
  String get noAccountsYet => 'Tu primera cuenta aparecerá aquí.';

  @override
  String get connected => 'Conectada';

  @override
  String get privacyNote =>
      'Tu correo se queda en este dispositivo. Nos conectamos directamente a tus servidores, sin nadie en medio.';

  @override
  String get newMessage => 'Nuevo mensaje';

  @override
  String get close => 'Cerrar';

  @override
  String get from => 'De';

  @override
  String get to => 'Para';

  @override
  String get cc => 'Cc';

  @override
  String get bcc => 'Cco';

  @override
  String get ccBcc => 'Cc  Cco';

  @override
  String get subject => 'Asunto';

  @override
  String get messageBody => 'Mensaje';

  @override
  String get addRecipient => 'Añadir';

  @override
  String removeRecipient(String name) {
    return 'Quitar a $name';
  }

  @override
  String undoSendHint(int seconds) {
    return 'Puedes deshacer el envío durante $seconds segundos';
  }

  @override
  String get sendNoRecipients => 'Añade al menos un destinatario.';

  @override
  String sendBadAddress(String address) {
    return '“$address” no es una dirección de correo.';
  }

  @override
  String get sending => 'Enviando…';

  @override
  String get sent => 'Enviado';

  @override
  String get undo => 'Deshacer';

  @override
  String get draftDiscarded => 'Borrador descartado';

  @override
  String get sendErrorPassword =>
      'El servidor de salida no aceptó la contraseña. Tu mensaje sigue aquí.';

  @override
  String get sendErrorUnreachable =>
      'No se pudo contactar con el servidor de salida. Tu mensaje sigue aquí.';

  @override
  String get sendErrorRejected =>
      'El servidor de salida rechazó el mensaje. Tu mensaje sigue aquí.';

  @override
  String get sendErrorOther =>
      'No se pudo enviar el mensaje. Tu mensaje sigue aquí.';

  @override
  String stepOf(int step, int total) {
    return '$step de $total';
  }

  @override
  String get whatsYourEmail => '¿Cuál es tu correo?';

  @override
  String get findSettingsHint =>
      'Buscaremos la configuración del servidor por ti.';

  @override
  String get continueAction => 'Continuar';

  @override
  String get lookingUp => 'Buscando…';

  @override
  String get setUpManually => 'Configurar manualmente';

  @override
  String get back => 'Atrás';

  @override
  String get weFoundSettings => 'Hemos encontrado tu configuración';

  @override
  String get incoming => 'Entrante';

  @override
  String get outgoing => 'Saliente';

  @override
  String get incomingAndOutgoing => 'Entrante y saliente';

  @override
  String get guessedSettings =>
      'Esta es la configuración habitual para tu dominio. Si la conexión falla, revísala.';

  @override
  String get yourName => 'Tu nombre';

  @override
  String get yourNameHint =>
      'Lo ven las personas a las que escribes. Opcional.';

  @override
  String get settingsNotFound =>
      'No encontramos la configuración para esta dirección. Las páginas de ayuda de tu proveedor la indican.';

  @override
  String get smtpServer => 'Servidor SMTP';

  @override
  String get username => 'Usuario';

  @override
  String get usedForBoth => 'Se usa para el correo entrante y saliente.';

  @override
  String get verifyAndConnect => 'Verificar y conectar';

  @override
  String get archive => 'Archivar';

  @override
  String get archived => 'Archivado';

  @override
  String get movedToTrash => 'Movido a la papelera';

  @override
  String get actionFailed =>
      'No se pudo mover el mensaje. Ha vuelto a la bandeja de entrada.';

  @override
  String get replyTitle => 'Responder';

  @override
  String quoteHeader(String date, String name) {
    return 'El $date, $name escribió:';
  }

  @override
  String get search => 'Buscar…';

  @override
  String get searchAllAccounts => 'Buscar en todas las cuentas';

  @override
  String searchResults(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count resultados',
      one: '1 resultado',
      zero: 'Sin resultados',
    );
    return '$_temp0';
  }

  @override
  String get searchFilters => 'Filtros';

  @override
  String get filterLastMonth => 'Último mes';

  @override
  String get filterAccount => 'Cuenta';

  @override
  String get searchOperators => 'Operadores';

  @override
  String get operatorNameHint => 'nombre';

  @override
  String get operatorDateHint => 'fecha';

  @override
  String get searchPeople => 'Personas';

  @override
  String get searchEmail => 'Correo';

  @override
  String personEmails(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos',
      one: '1 correo',
    );
    return '$_temp0';
  }

  @override
  String get searchNoResults => 'No se encontró nada';

  @override
  String get searchNoResultsHint =>
      'Prueba con menos palabras u otra ortografía.';

  @override
  String get searchError => 'No se ha podido buscar en tus correos.';

  @override
  String get searchNoResultsFilters => 'Sin resultados con estos filtros';

  @override
  String get searchNoResultsFiltersHint =>
      'Quita un filtro u operador para ampliar la búsqueda.';

  @override
  String get clearFilters => 'Borrar filtros';

  @override
  String get searchEmptyHint =>
      'Busca en todas las cuentas por palabra, remitente o fecha, incluso sin conexión.';

  @override
  String searchMatches(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count coincidencias',
      one: '1 coincidencia',
    );
    return '$_temp0';
  }

  @override
  String get openConversation => 'Abrir conversación';

  @override
  String get noMessageToShow => 'Ningún mensaje que mostrar';

  @override
  String searchStats(int accounts, String emails, String seconds) {
    String _temp0 = intl.Intl.pluralLogic(
      accounts,
      locale: localeName,
      other: '$accounts cuentas',
      one: '1 cuenta',
    );
    return 'Buscado en $_temp0 · $emails correos · $seconds s · índice local, funciona sin conexión';
  }

  @override
  String get keyMove => 'mover';

  @override
  String get keyOpen => 'abrir';

  @override
  String get privacyImagesBlocked => 'Imágenes bloqueadas';

  @override
  String privacyImagesBlockedStopped(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count rastreadores detenidos',
      one: '1 rastreador detenido',
    );
    return 'Imágenes bloqueadas · $_temp0';
  }

  @override
  String get privacyLoadingImages => 'Cargando imágenes…';

  @override
  String get privacyImagesLoaded => 'Imágenes cargadas';

  @override
  String get privacyImagesLoadedStopped =>
      'Imágenes cargadas · rastreadores aún detenidos';

  @override
  String privacyTrackersStopped(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count rastreadores detenidos',
      one: '1 rastreador detenido',
    );
    return '$_temp0';
  }

  @override
  String privacyLinksCleaned(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count enlaces limpiados',
      one: '1 enlace limpiado',
    );
    return '$_temp0';
  }

  @override
  String get privacySheetTitle => 'Privacidad de este mensaje';

  @override
  String get privacySheetSubtitle =>
      'El remitente no puede saber si lo abriste ni cuándo.';

  @override
  String get trackerPixel => 'Píxel de apertura';

  @override
  String get trackerFont => 'Fuente remota';

  @override
  String get trackerStyle => 'Estilo remoto';

  @override
  String get trackerLinks => 'Enlaces rastreados';

  @override
  String get trackerStopped => 'Detenido';

  @override
  String get loadImagesOnce => 'Cargar imágenes una vez';

  @override
  String get imagesAlreadyLoaded => 'Imágenes ya cargadas';

  @override
  String trustSender(String name) {
    return 'Confiar siempre en $name';
  }

  @override
  String senderTrusted(String name) {
    return '$name es de confianza';
  }

  @override
  String get alwaysBlockImages => 'Bloquear siempre las imágenes remotas';

  @override
  String get alwaysBlockImagesHint =>
      'Se aplica a todos los remitentes no de confianza';

  @override
  String get imageNotLoaded => 'Imagen no cargada';

  @override
  String get suspiciousLinkTitle => 'Revisa este enlace';

  @override
  String suspiciousLinkBody(String shown, String real) {
    return 'El texto muestra $shown, pero el enlace lleva a $real.';
  }

  @override
  String get openAnyway => 'Abrir de todos modos';

  @override
  String get linkTargetTitle => 'Adónde lleva este enlace';

  @override
  String get linkOpen => 'Abrir enlace';

  @override
  String get linkCopy => 'Copiar enlace';

  @override
  String get linkCopied => 'Enlace copiado';

  @override
  String get dontOpen => 'No abrir';

  @override
  String get riskProgram => 'Un programa que puede ejecutarse';

  @override
  String riskDisguised(String kind) {
    return 'Un programa, con nombre de $kind';
  }

  @override
  String get riskMacros => 'Tiene macros que pueden ejecutarse';

  @override
  String get riskLocked => 'Protegido con contraseña';

  @override
  String get riskOpenProgram => '¿Abrir este programa?';

  @override
  String get riskOpenFile => '¿Abrir este archivo?';

  @override
  String get riskOpenArchive => '¿Abrir este archivo comprimido?';

  @override
  String riskBodyProgram(String name) {
    return '$name es un programa. Los programas que llegan por correo pueden tomar el control de tu dispositivo. Ábrelo solo si lo esperabas.';
  }

  @override
  String riskBodyDisguised(String name, String kind) {
    return '$name parece un $kind, pero es un programa. Los programas que llegan por correo pueden tomar el control de tu dispositivo. Ábrelo solo si lo esperabas.';
  }

  @override
  String riskBodyMacros(String name) {
    return '$name tiene macros, que pueden ejecutarse al abrirlo. Ábrelo solo si lo esperabas.';
  }

  @override
  String riskBodyLocked(String name) {
    return '$name está protegido con contraseña, así que nadie puede mirar dentro. Ábrelo solo si lo esperabas.';
  }

  @override
  String get riskWeb => 'Una página web';

  @override
  String get riskOpenWeb => '¿Abrir esta página web?';

  @override
  String riskBodyWeb(String name) {
    return '$name es una página web: se abre en tu navegador. Nunca escribas una contraseña ahí: una página enviada por correo puede parecerse a cualquier inicio de sesión.';
  }

  @override
  String riskFileFrom(String name, String size, String email) {
    return '$name · $size · de $email';
  }

  @override
  String get settings => 'Ajustes';

  @override
  String get backToMail => 'Volver al correo';

  @override
  String get settingsAccountsTitle => 'Cuentas';

  @override
  String settingsAccountsSubtitle(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count buzones IMAP, una sola bandeja.',
      one: 'Un buzón IMAP.',
    );
    return '$_temp0 El color indica de dónde viene cada correo.';
  }

  @override
  String accountKindImap(String email) {
    return '$email · IMAP';
  }

  @override
  String get addAccountShort => 'Añadir cuenta';

  @override
  String get addAccountNote =>
      'IMAP y SMTP. Gmail, iCloud y Fastmail se configuran solos.';

  @override
  String get privacyTitle => 'Privacidad y seguridad';

  @override
  String get privacySubtitle =>
      'Todo ocurre en este dispositivo. Ningún dato sale de tu buzón.';

  @override
  String get blockImagesSetting => 'Bloquear imágenes remotas';

  @override
  String get blockImagesSettingHint =>
      'Las imágenes solo se cargan cuando lo pides.';

  @override
  String get stopPixelsSetting => 'Detener píxeles de seguimiento';

  @override
  String get stopPixelsSettingHint =>
      'Los remitentes no pueden saber si abres un mensaje ni cuándo.';

  @override
  String get cleanLinksSetting => 'Limpiar enlaces';

  @override
  String get cleanLinksSettingHint =>
      'Quita utm y parámetros de seguimiento antes de abrir.';

  @override
  String get warnLinksSetting => 'Avisar de enlaces sospechosos';

  @override
  String get warnLinksSettingHint =>
      'Pregunta antes de abrir un enlace que muestra una dirección y lleva a otra.';

  @override
  String get last30Days => 'Últimos 30 días';

  @override
  String get trackersStoppedLabel => 'rastreadores detenidos';

  @override
  String get linksCleanedLabel => 'enlaces limpiados';

  @override
  String privacyStatsDetail(String pixels, String styles, int suspicious) {
    String _temp0 = intl.Intl.pluralLogic(
      suspicious,
      locale: localeName,
      other: '$suspicious enlaces sospechosos señalados',
      one: '1 enlace sospechoso señalado',
    );
    return 'Píxeles de apertura $pixels · fuentes y estilos remotos $styles · $_temp0';
  }

  @override
  String get trustedSenders => 'Remitentes de confianza';

  @override
  String get trustedSendersHint => 'las imágenes siempre se cargan';

  @override
  String trustedSince(String email, String date) {
    return '$email · desde $date';
  }

  @override
  String get removeTrusted => 'Quitar';

  @override
  String get noTrustedSenders =>
      'Ningún remitente de confianza. Las imágenes siguen bloqueadas para todos.';

  @override
  String appVersionLine(String version) {
    return 'Piuma Mail $version · GPL-3.0';
  }

  @override
  String get attachFile => 'Adjuntar archivo';

  @override
  String removeAttachment(String name) {
    return 'Quitar $name';
  }

  @override
  String attachmentLabel(String name, String size) {
    return '$name, $size';
  }

  @override
  String attachmentSaved(String name) {
    return '$name guardado en Descargas';
  }

  @override
  String attachmentNotSaved(String name) {
    return 'No se pudo descargar $name. Comprueba la conexión e inténtalo de nuevo.';
  }

  @override
  String filesTooLarge(String max) {
    return 'Los adjuntos pueden sumar como máximo $max. Quita alguno e inténtalo de nuevo.';
  }

  @override
  String fileNotRead(String name) {
    return 'No se pudo leer $name.';
  }

  @override
  String get folderSent => 'Enviados';

  @override
  String get folderArchive => 'Archivo';

  @override
  String folderSummary(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count cuentas',
      one: 'Una cuenta',
    );
    return '$_temp0';
  }

  @override
  String toPeopleToday(String people, String time) {
    return 'para $people · hoy a las $time';
  }

  @override
  String toPeopleYesterday(String people, String time) {
    return 'para $people · ayer a las $time';
  }

  @override
  String toPeopleOn(String people, String date, String time) {
    return 'para $people · $date a las $time';
  }

  @override
  String get emptyFolder => 'Aún no hay nada aquí.';

  @override
  String threadMessages(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count mensajes',
      one: '1 mensaje',
    );
    return '$_temp0';
  }

  @override
  String conversationSummary(int count, String people) {
    return '$count mensajes · $people';
  }

  @override
  String readMessages(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count mensajes leídos',
      one: '1 mensaje leído',
    );
    return '$_temp0';
  }

  @override
  String newMessages(int count) {
    return '$count nuevos';
  }

  @override
  String get you => 'tú';

  @override
  String get quotedTextHidden => '··· texto citado oculto';

  @override
  String get showQuotedText => 'Mostrar texto citado';

  @override
  String get youName => 'Tú';

  @override
  String yesterdayAt(String time) {
    return 'Ayer $time';
  }

  @override
  String get pickMessage => 'Seleccionar';

  @override
  String get unpickMessage => 'Seleccionado';

  @override
  String get selectAll => 'Seleccionar todo';

  @override
  String pickedOf(int count, int total) {
    return '$count de $total seleccionados';
  }

  @override
  String get deselect => 'Deseleccionar';

  @override
  String conversationsPicked(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'conversaciones seleccionadas',
      one: 'conversación seleccionada',
    );
    return '$_temp0';
  }

  @override
  String pickedFromOne(String name) {
    return 'de $name';
  }

  @override
  String pickedFromList(String names, String last) {
    return 'de $names y $last';
  }

  @override
  String pickedFromMore(String names, int count) {
    return 'de $names y $count más';
  }

  @override
  String andMore(String name, int count) {
    return '$name y $count más';
  }

  @override
  String get markRead => 'Marcar como leído';

  @override
  String get markUnread => 'Marcar como no leído';

  @override
  String get hintArchive => 'archivar';

  @override
  String get hintUnread => 'no leído';

  @override
  String get hintDeselect => 'deseleccionar';

  @override
  String archivedMany(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count conversaciones archivadas',
      one: 'Archivado',
    );
    return '$_temp0';
  }

  @override
  String trashedMany(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count conversaciones movidas a la papelera',
      one: 'Movido a la papelera',
    );
    return '$_temp0';
  }

  @override
  String get seenFailed =>
      'No se pudo contactar con el servidor. Leído y no leído vuelven a estar como antes.';

  @override
  String get signaturesTitle => 'Firmas';

  @override
  String get newSignature => 'Nueva firma';

  @override
  String get newSignatureLabel => 'Nueva firma';

  @override
  String get noSignatures => 'Aún no hay firmas. Crea una con Nueva firma.';

  @override
  String get signatureTemplate => 'Plantilla';

  @override
  String get signatureLogo => 'Logotipo';

  @override
  String get signatureLabelField => 'Nombre de la firma';

  @override
  String get signatureAccount => 'Cuenta';

  @override
  String get signatureName => 'Nombre';

  @override
  String get signatureRole => 'Cargo';

  @override
  String get signatureCompany => 'Empresa';

  @override
  String get signaturePhone => 'Teléfono';

  @override
  String get signatureWebsite => 'Sitio web';

  @override
  String get signatureAccent => 'Color de acento';

  @override
  String get accentBlue => 'Acento azul';

  @override
  String get accentBlack => 'Acento negro';

  @override
  String get accentTerracotta => 'Acento terracota';

  @override
  String get signatureWhen => 'Cuándo usarla';

  @override
  String signatureForNew(String email) {
    return 'Correos nuevos de $email';
  }

  @override
  String get signatureForReplies => 'Respuestas y reenvíos';

  @override
  String get signatureNone => 'Ninguna';

  @override
  String get deleteSignature => 'Eliminar firma';

  @override
  String get signatureDeleteHint => 'Los correos ya enviados la conservan.';

  @override
  String get signaturePreview => 'Vista previa';

  @override
  String get previewLight => 'Claro';

  @override
  String get previewDark => 'Oscuro';

  @override
  String get previewText => 'Texto';

  @override
  String get signatureSampleText =>
      'Hola, Luca:\nte adjunto los archivos finales. Dime si necesitas algo más.\n\nHablamos pronto,';

  @override
  String get signatureNote =>
      'Sin imágenes: la firma llega limpia incluso donde las imágenes están bloqueadas, y la versión de texto plano se crea por ti.';

  @override
  String get signatureNoteLogo =>
      'El logotipo viaja dentro del correo (máx. 40 KB) con texto alternativo, así que nunca pide “cargar imágenes” y no rastrea a nadie. La versión de texto plano se crea por ti.';

  @override
  String get signatureUseAll => 'todo';

  @override
  String get signatureUseNew => 'correos nuevos';

  @override
  String get signatureUseReplies => 'respuestas y reenvíos';

  @override
  String get signatureUseNone => 'sin usar';

  @override
  String get templateMinimal => 'Mínima';

  @override
  String get templateClassic => 'Clásica';

  @override
  String get templateMonogram => 'Monograma';

  @override
  String get templateLogo => 'Con logotipo';

  @override
  String get noLogo => 'SIN LOGO';

  @override
  String get logoHint => 'PNG o JPEG, reducido a 40 KB automáticamente';

  @override
  String get removeLogo => 'Quitar';

  @override
  String get uploadLogo => 'Subir';

  @override
  String get logoTooBig =>
      'Este logotipo supera los 40 KB incluso reducido. Prueba con uno más sencillo.';

  @override
  String get logoNotImage => 'Elige una imagen PNG o JPEG.';

  @override
  String signatureChip(String label) {
    return 'Firma · $label';
  }

  @override
  String get noSignature => 'Sin firma';

  @override
  String get manageSignatures => 'Gestionar firmas…';

  @override
  String get signatureUsedNew => 'Correos nuevos';

  @override
  String get signatureUsedReplies => 'Respuestas';

  @override
  String get composeSignatureNote =>
      'La firma sigue a la cuenta De: su firma para correos nuevos, la corta para respuestas y reenvíos.';

  @override
  String get noticeOpen => 'Abrir';

  @override
  String get noticeChannel => 'Correo nuevo';

  @override
  String noticeTitleMany(String sender, int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos',
      one: '1 correo',
    );
    return '$sender · $_temp0';
  }

  @override
  String get notificationsTitle => 'Notificaciones';

  @override
  String get notificationsLead => 'Pocas, y solo cuando importan.';

  @override
  String get notifyAbout => 'Avisarme de';

  @override
  String get notifyPeople => 'Solo personas';

  @override
  String get notifyPeopleHint =>
      'Correo escrito por personas. Sin boletines, recibos ni mensajes automáticos.';

  @override
  String get notifyRecommended => 'Recomendado';

  @override
  String get notifyAll => 'Todo';

  @override
  String get notifyAllHint =>
      'Cada correo nuevo que llega a la bandeja de entrada.';

  @override
  String get notifyOff => 'Nada';

  @override
  String get notifyOffHint => 'Consulta cuando quieras. Sin globos ni sonidos.';

  @override
  String get quietHours => 'Horas de silencio';

  @override
  String get quietTitle => 'Cada noche';

  @override
  String get quietHint => 'El correo sigue llegando, en silencio.';

  @override
  String get quietFrom => 'De';

  @override
  String get quietTo => 'a';

  @override
  String quietFromLabel(String time) {
    return 'Las horas de silencio empiezan a las $time';
  }

  @override
  String quietToLabel(String time) {
    return 'Las horas de silencio terminan a las $time';
  }

  @override
  String phoneSearch(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count cuentas',
      one: '1 cuenta',
    );
    return 'Buscar en $_temp0';
  }

  @override
  String get phoneAccountsAll => 'Todas';

  @override
  String phoneAccountsLabel(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'las $count cuentas',
      one: '1 cuenta',
    );
    return 'Mostrando $_temp0';
  }

  @override
  String get composeMessage => 'Redactar un mensaje';

  @override
  String get moreActions => 'Más acciones';

  @override
  String quickReplyHint(String name) {
    return 'Responder a $name…';
  }

  @override
  String get sendReply => 'Enviar respuesta';

  @override
  String get cancel => 'Cancelar';

  @override
  String get pickAll => 'Todos';

  @override
  String get pickNone => 'Ninguno';

  @override
  String get pickRead => 'Leídos';

  @override
  String get pickUnread => 'No leídos';

  @override
  String phoneSelectedWord(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'seleccionados',
      one: 'seleccionado',
    );
    return '$_temp0';
  }

  @override
  String phoneOfTotal(int total) {
    return 'de $total';
  }

  @override
  String phoneSelected(int count, int total) {
    return '$count de $total seleccionados';
  }

  @override
  String get phoneSelectActions => 'Acciones sobre la selección';

  @override
  String get clearSearch => 'Borrar búsqueda';

  @override
  String get settingsAbout => 'Acerca de';

  @override
  String get settingsMail => 'Correo';

  @override
  String get settingsApp => 'Aplicación';

  @override
  String get writingTitle => 'Escritura';

  @override
  String get readingTitle => 'Lectura';

  @override
  String get readingSubtitle =>
      'Cómo se ve la lista, y lo que te ayuda a leer.';

  @override
  String get organizingTitle => 'Organización';

  @override
  String get organizingSubtitle => 'Zonas, boletines, carpetas y etiquetas.';

  @override
  String signaturesCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count firmas',
      one: '1 firma',
    );
    return '$_temp0';
  }

  @override
  String get openSourceLine => 'Código abierto · GPL-3.0';

  @override
  String get motto => 'El correo, más ligero.';

  @override
  String get appName => 'Piuma Mail';

  @override
  String phoneAccountsMenu(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count cuentas',
      one: '1 cuenta',
    );
    return '$_temp0, cuentas y Ajustes';
  }

  @override
  String get allAccounts => 'Todas las cuentas';

  @override
  String allAccountsDetail(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count bandejas juntas',
      one: '1 bandeja',
    );
    return '$_temp0';
  }

  @override
  String phoneAccountMenu(String name) {
    return 'Solo $name, cuentas y Ajustes';
  }

  @override
  String accountOnly(String name) {
    return 'Solo $name';
  }

  @override
  String get showAllAccounts => 'Mostrar todas';

  @override
  String get phoneFolders => 'Carpetas';

  @override
  String phoneSearchOne(String name) {
    return 'Buscar en $name';
  }

  @override
  String get welcomeLead =>
      'Conecta tus cuentas IMAP y léelo todo en una sola bandeja, sin ruido.';

  @override
  String get staysOnDevice => 'Tu correo se queda en tu dispositivo';

  @override
  String get editServers => 'Editar';

  @override
  String get serverHost => 'Servidor';

  @override
  String get offlineTitle => 'Estás sin conexión';

  @override
  String get offlineDetail =>
      'el correo saliente se envía cuando vuelvas a estar en línea';

  @override
  String downloadingAccount(String name) {
    return 'Descargando $name';
  }

  @override
  String downloadingCount(String done, String total) {
    return '$done de $total';
  }

  @override
  String accountCantConnect(String name) {
    return 'La cuenta $name no puede conectarse';
  }

  @override
  String passwordChanged(String email) {
    return '¿Ha cambiado la contraseña? Ha dejado de llegar el correo de $email.';
  }

  @override
  String get signInAgain => 'Iniciar sesión de nuevo';

  @override
  String get later => 'Más tarde';

  @override
  String signInTo(String name) {
    return 'Iniciar sesión en $name';
  }

  @override
  String get signIn => 'Iniciar sesión';

  @override
  String get signingIn => 'Iniciando sesión…';

  @override
  String get allCaughtUp => 'Todo al día';

  @override
  String get allCaughtUpDetail =>
      'Nadie te está esperando. El resto del día es tuyo.';

  @override
  String get countOf => 'de';

  @override
  String get draftSaved => 'Borrador guardado';

  @override
  String get draftNotSaved => 'No guardado';

  @override
  String get draftNotSavedToast => 'Borrador no guardado';

  @override
  String get reopen => 'Reabrir';

  @override
  String get discard => 'Descartar';

  @override
  String get discardDraft => 'Descartar borrador';

  @override
  String get noRecipients => 'Sin destinatarios';

  @override
  String get folderDrafts => 'Borradores';

  @override
  String accountFolders(String name) {
    return 'Carpetas de $name';
  }

  @override
  String get moveShort => 'Mover';

  @override
  String get moveTo => 'Mover a…';

  @override
  String moveToIn(String name) {
    return 'Mover a una carpeta de $name';
  }

  @override
  String get noFoldersMatch => 'Ninguna carpeta con ese nombre';

  @override
  String noOtherFolders(String name) {
    return '$name aún no tiene otras carpetas';
  }

  @override
  String movedMany(int count, String folder) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count conversaciones movidas a $folder',
      one: 'Movido a $folder',
    );
    return '$_temp0';
  }

  @override
  String outboxHeader(int count) {
    return 'Bandeja de salida · $count';
  }

  @override
  String outboxTo(String names) {
    return 'Para $names';
  }

  @override
  String get outboxWaiting => 'En espera';

  @override
  String get outboxNotSent => 'No enviado';

  @override
  String outboxRefused(String reason) {
    return 'El servidor lo rechazó: $reason';
  }

  @override
  String get outboxMaybeSent => 'Puede que se haya enviado';

  @override
  String get outboxMaybeSentCheck =>
      'La conexión se cortó al enviarlo. Mira en Enviados antes de enviarlo otra vez.';

  @override
  String get outboxRedirectTitle => 'Redirección en espera';

  @override
  String get outboxRedirectLine => 'Redirigido sin cambios';

  @override
  String get outboxRedirectBody =>
      'Una redirección sale tal como llegó el correo, así que no hay nada que editar. Cancélala o intenta enviarla otra vez.';

  @override
  String get outboxCancelRedirect => 'Cancelar redirección';

  @override
  String get outboxRedirectCancelled => 'Redirección cancelada';

  @override
  String get dataProblemTitle => 'Piuma no pudo abrir sus datos';

  @override
  String get dataProblemBody =>
      'Tu correo está a salvo en tus servidores y aquí no ha cambiado nada. Vuelve a intentarlo; si sigue pasando, avísanos con lo que dice Piuma.';

  @override
  String get dataProblemNewer =>
      'Estos datos los escribió una versión más nueva de Piuma. Actualiza Piuma para abrirlos; aquí no ha cambiado nada.';

  @override
  String get inOutbox =>
      'En la bandeja de salida · se envía cuando vuelvas a estar en línea';

  @override
  String get editAction => 'Editar';

  @override
  String get backgroundTitle => 'Correo nuevo en cuanto llega';

  @override
  String get backgroundBody =>
      'Piuma permanece conectada a tus cuentas, sin ningún servidor en medio. Android te pedirá dos cosas: mostrar notificaciones y dejar que Piuma funcione en segundo plano.';

  @override
  String get newMailHeading => 'Correo nuevo';

  @override
  String get deliveryInstant => 'En cuanto llega';

  @override
  String get deliveryInstantHint => 'Mantiene un aviso silencioso en el panel';

  @override
  String get deliveryPeriodic => 'Cada 15 minutos';

  @override
  String get deliveryPeriodicHint => 'Sin aviso; Android puede esperar más';

  @override
  String get folderNewsletters => 'Boletines';

  @override
  String newslettersTileLabel(int count) {
    return 'Boletines, $count sin leer';
  }

  @override
  String newsletterRowMeta(int minutes, String when) {
    return '$minutes min · $when';
  }

  @override
  String newsletterReadTime(int minutes, String time) {
    return '$minutes min de lectura · llegó a las $time';
  }

  @override
  String newsletterArrived(String time) {
    return 'Llegó a las $time';
  }

  @override
  String newsletterArrivedOn(String date) {
    return 'Llegó el $date';
  }

  @override
  String newsletterReadTimeOn(int minutes, String date) {
    return '$minutes min de lectura · llegó el $date';
  }

  @override
  String get dayToday => 'hoy';

  @override
  String get dayYesterday => 'ayer';

  @override
  String get readLater => 'Leer más tarde';

  @override
  String get readLaterDone => 'Se queda sin leer';

  @override
  String get unsubscribe => 'Darse de baja';

  @override
  String unsubscribeTitle(String sender) {
    return '¿Darse de baja de $sender?';
  }

  @override
  String unsubscribeOneClick(String sender) {
    return '$sender recibe una única petición para dejar de enviar. No se abre nada, y lo que ya llegó se queda aquí.';
  }

  @override
  String unsubscribeMail(String address) {
    return 'Se envía un mensaje desde tu cuenta a $address para pedirlo. Lo que ya llegó se queda aquí.';
  }

  @override
  String unsubscribeMailTo(String address) {
    return 'Para: $address';
  }

  @override
  String unsubscribeMailSubject(String subject) {
    return 'Asunto: $subject';
  }

  @override
  String get unsubscribePage => 'Su página de baja se abre en el navegador.';

  @override
  String unsubscribeNone(String sender) {
    return '$sender no ofrece forma de darse de baja. Muévelo a la bandeja de entrada o archiva lo que llegue.';
  }

  @override
  String get unsubscribeConfirm => 'Darse de baja';

  @override
  String get unsubscribeOpen => 'Abrir página';

  @override
  String unsubscribeDone(String sender) {
    return 'Te has dado de baja de $sender';
  }

  @override
  String get unsubscribeFailed =>
      'No se pudo dar de baja. Comprueba la conexión e inténtalo de nuevo.';

  @override
  String get alwaysInInbox => 'Siempre en la bandeja de entrada';

  @override
  String alwaysInInboxDone(String sender) {
    return 'El correo de $sender irá ahora a la bandeja de entrada';
  }

  @override
  String get newslettersArchiveNote =>
      '¿Leídos hace más de 7 días? Se archivan solos';

  @override
  String get newslettersEmpty => 'Sin boletines';

  @override
  String get newslettersFailed => 'No se pudieron mostrar tus boletines.';

  @override
  String newslettersToRead(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count por leer',
      one: '1 por leer',
      zero: 'Todo leído',
    );
    return '$_temp0';
  }

  @override
  String newslettersMinutes(int minutes) {
    return '$minutes min';
  }

  @override
  String newslettersMinutesLong(int minutes) {
    return '$minutes minutos en total';
  }

  @override
  String newslettersNew(int count) {
    return '$count nuevos';
  }

  @override
  String get folderVault => 'Bóveda';

  @override
  String vaultTileLabel(String status) {
    return 'Bóveda, $status';
  }

  @override
  String vaultSidebarLabel(int count) {
    return 'Bóveda, $count pendientes';
  }

  @override
  String vaultDue(String when) {
    return 'Vence $when';
  }

  @override
  String vaultArrives(String when) {
    return 'Llega $when';
  }

  @override
  String get vaultAllClear => 'Todo bien';

  @override
  String get vaultToday => 'Hoy';

  @override
  String get vaultTomorrow => 'Mañana';

  @override
  String get dayTomorrow => 'mañana';

  @override
  String vaultInDays(int days) {
    String _temp0 = intl.Intl.pluralLogic(
      days,
      locale: localeName,
      other: 'en $days días',
      one: 'mañana',
      zero: 'hoy',
    );
    return '$_temp0';
  }

  @override
  String get parcelOrdered => 'Pedido';

  @override
  String get parcelShipped => 'Enviado';

  @override
  String get parcelTransit => 'En tránsito';

  @override
  String get parcelDelivered => 'Entregado';

  @override
  String vaultDeliveredOn(String day) {
    return 'Entregado $day';
  }

  @override
  String vaultCarrierFrom(String carrier, String merchant) {
    return '$carrier · de $merchant';
  }

  @override
  String vaultFrom(String merchant) {
    return 'De $merchant';
  }

  @override
  String vaultLastScan(String place) {
    return 'Último escaneo: $place';
  }

  @override
  String get vaultDueLabel => 'Vence';

  @override
  String get vaultPaid => 'Pagado';

  @override
  String get vaultDownloadPdf => 'Descargar PDF';

  @override
  String get vaultMarkPaid => 'Marcar como pagado';

  @override
  String get vaultPaidFailed => 'No se pudo guardar. Inténtalo de nuevo.';

  @override
  String vaultFlight(String number, String date) {
    return 'Vuelo $number · $date';
  }

  @override
  String vaultCityTime(String city, String time) {
    return '$city · $time';
  }

  @override
  String get vaultSeat => 'Asiento';

  @override
  String get vaultCode => 'Código';

  @override
  String get vaultBoardingPass => 'Tarjeta de embarque';

  @override
  String vaultPeople(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count personas',
      one: '1 persona',
    );
    return '$_temp0';
  }

  @override
  String get vaultConfirmed => 'confirmado';

  @override
  String get vaultPending => 'por confirmar';

  @override
  String get vaultCancelled => 'cancelado';

  @override
  String get vaultDirections => 'Cómo llegar';

  @override
  String get vaultNotePhone =>
      'Leído en el dispositivo desde el correo original · toca una tarjeta para abrirlo';

  @override
  String get vaultEmpty =>
      'Paquetes, gastos, viajes y más aparecen aquí, leídos en este dispositivo desde sus correos.';

  @override
  String get vaultFailed => 'No se pudo mostrar tu Bóveda.';

  @override
  String get folderAttachments => 'Adjuntos';

  @override
  String get attachmentsSubtitle =>
      'Todos los archivos que has recibido, sin abrir el correo';

  @override
  String get attachmentsAll => 'Todo';

  @override
  String get attachmentsMedia => 'Fotos y multimedia';

  @override
  String get attachmentsDocuments => 'Documentos';

  @override
  String get attachmentsSheets => 'Hojas de cálculo';

  @override
  String get attachmentsFilter => 'Filtrar por tipo';

  @override
  String get attachmentsSearch => 'Buscar archivos o remitentes';

  @override
  String get attachmentsSearchLabel => 'Buscar adjuntos';

  @override
  String get attachmentsRecent => 'Recientes';

  @override
  String get attachmentsLargest => 'Más grandes';

  @override
  String attachmentsSortLabel(String sort) {
    return 'Ordenar por: $sort';
  }

  @override
  String get attachmentsThisWeek => 'Esta semana';

  @override
  String get attachmentsEarlier => 'Antes';

  @override
  String attachmentsMeta(String name, String size, String when) {
    return 'De: $name · $size · $when';
  }

  @override
  String get attachmentsDownload => 'Descargar';

  @override
  String get attachmentsOpenEmail => 'Abrir correo';

  @override
  String get attachmentsEmail => 'Correo';

  @override
  String attachmentsCardLabel(String name, String from, String size) {
    return '$name, de $from, $size';
  }

  @override
  String attachmentsDownloadLabel(String name) {
    return 'Descargar $name';
  }

  @override
  String attachmentsEmailLabel(String from) {
    return 'Abrir correo de $from';
  }

  @override
  String get attachmentsNoneNew => 'Nada nuevo';

  @override
  String attachmentsTileLabel(String status) {
    return 'Adjuntos, $status';
  }

  @override
  String get attachmentsEmpty =>
      'Los archivos que recibes aparecen aquí, de todas las cuentas.';

  @override
  String get attachmentsFailed => 'No se pudieron mostrar tus archivos.';

  @override
  String attachmentsNoMatch(String query) {
    return 'Ningún archivo coincide con “$query”';
  }

  @override
  String attachmentsNew(int count) {
    return '$count nuevos';
  }

  @override
  String get folderSnoozed => 'Pospuestos';

  @override
  String get snoozeUntilTitle => 'Posponer hasta…';

  @override
  String get snoozeEvening => 'Esta tarde';

  @override
  String get snoozeMorning => 'Mañana por la mañana';

  @override
  String get snoozeWeekend => 'Fin de semana';

  @override
  String get snoozeNextWeek => 'La semana que viene';

  @override
  String snoozeTileToday(String time) {
    return 'hoy $time';
  }

  @override
  String snoozeToday(String time) {
    return 'hoy, $time';
  }

  @override
  String snoozeTomorrow(String time) {
    return 'mañana, $time';
  }

  @override
  String snoozeTomorrowShort(String time) {
    return 'mañana $time';
  }

  @override
  String snoozedMany(int count, String when) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count conversaciones pospuestas hasta $when',
      one: 'Pospuesto hasta $when',
    );
    return '$_temp0';
  }

  @override
  String get wakeNow => 'Volver a la bandeja';

  @override
  String wokenMany(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count conversaciones de vuelta en la bandeja',
      one: 'De vuelta en la bandeja',
    );
    return '$_temp0';
  }

  @override
  String get sectionTomorrow => 'Mañana';

  @override
  String get sectionLater => 'Más adelante';

  @override
  String get sendLater => 'Enviar más tarde';

  @override
  String get sendLaterTomorrowMorning => 'Mañana por la mañana';

  @override
  String get sendLaterTomorrowAfternoon => 'Mañana por la tarde';

  @override
  String get sendLaterMondayMorning => 'El lunes por la mañana';

  @override
  String scheduleTomorrow(String time) {
    return 'Programar para mañana a las $time';
  }

  @override
  String scheduleOn(String day, String time) {
    return 'Programar para el $day a las $time';
  }

  @override
  String get sendLaterNote =>
      'Se envía desde este dispositivo a esa hora. Si está apagado, sale en cuanto se encienda.';

  @override
  String get sendLaterNoteIos =>
      'Se envía cuando Piuma está abierta. Piuma no usa servidores propios, así que si la app está cerrada a esa hora, sale en cuanto la abras.';

  @override
  String scheduledToast(String when) {
    return 'Programado para $when';
  }

  @override
  String get paletteLabel => 'Paleta de comandos';

  @override
  String get paletteHint => 'Busca o ejecuta un comando';

  @override
  String get paletteActions => 'Acciones';

  @override
  String get paletteMessages => 'Mensajes';

  @override
  String paletteWriteTo(String name) {
    return 'Escribir a $name';
  }

  @override
  String paletteOnlyFrom(String name) {
    return 'Mostrar solo mensajes de $name';
  }

  @override
  String paletteFilesFrom(String name) {
    return 'Adjuntos de $name';
  }

  @override
  String paletteFiles(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count archivos',
      one: '1 archivo',
    );
    return '$_temp0';
  }

  @override
  String paletteSearchAll(String query) {
    return 'Buscar “$query” en todo el correo';
  }

  @override
  String paletteGoTo(String place) {
    return 'Ir a $place';
  }

  @override
  String get paletteMove => 'mover';

  @override
  String get paletteRun => 'ejecutar';

  @override
  String get paletteAnywhere => 'desde cualquier pantalla';

  @override
  String senderCardLabel(String name) {
    return 'Ficha de $name';
  }

  @override
  String get senderKind => 'Remitente';

  @override
  String get senderClose => 'Cerrar ficha';

  @override
  String get senderWrite => 'Escribir';

  @override
  String get senderAll => 'Todos los correos';

  @override
  String get senderMute => 'Silenciar';

  @override
  String get senderMuted => 'Silenciado';

  @override
  String senderArrivesIn(String account) {
    return 'Llega a $account';
  }

  @override
  String get senderConversations => 'Conversaciones';

  @override
  String get senderNoMail => 'Aún no hay correos suyos en este dispositivo.';

  @override
  String senderMutedToast(String name) {
    return 'No más notificaciones de $name';
  }

  @override
  String get newslettersDoArchive => 'archivar';

  @override
  String get foldersHeading => 'Carpetas';

  @override
  String get foldersNone => 'Sin carpetas propias';

  @override
  String get inviteLabel => 'Invitación';

  @override
  String get inviteYes => 'Sí';

  @override
  String get inviteMaybe => 'Quizás';

  @override
  String get inviteNo => 'No';

  @override
  String get inviteRespond => 'Responder a la invitación';

  @override
  String get inviteAllDay => 'Todo el día';

  @override
  String get inviteRepeats => 'se repite';

  @override
  String get inviteYouAccepted => 'Has aceptado';

  @override
  String get inviteYouTentative => 'Has respondido quizás';

  @override
  String get inviteYouDeclined => 'Has rechazado';

  @override
  String get inviteNotSent =>
      'No se pudo enviar tu respuesta. Inténtalo de nuevo.';

  @override
  String get inviteCancelled => 'Este evento se ha cancelado';

  @override
  String get inviteYours => 'Enviaste esta invitación';

  @override
  String inviteAttendees(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count asistentes',
      one: '1 asistente',
    );
    return '$_temp0';
  }

  @override
  String inviteWillGet(String name) {
    return '$name recibirá tu respuesta';
  }

  @override
  String inviteQueued(String name) {
    return 'llega a $name cuando vuelvas a estar en línea';
  }

  @override
  String inviteTheyAccepted(String name) {
    return '$name ha aceptado';
  }

  @override
  String inviteTheyTentative(String name) {
    return '$name ha respondido quizás';
  }

  @override
  String inviteTheyDeclined(String name) {
    return '$name ha rechazado';
  }

  @override
  String inviteSubjectAccepted(String summary) {
    return 'Aceptado: $summary';
  }

  @override
  String inviteSubjectTentative(String summary) {
    return 'Quizás: $summary';
  }

  @override
  String inviteSubjectDeclined(String summary) {
    return 'Rechazado: $summary';
  }

  @override
  String inviteTextAccepted(String name) {
    return '$name ha aceptado esta invitación.';
  }

  @override
  String inviteTextTentative(String name) {
    return '$name quizás vaya.';
  }

  @override
  String inviteTextDeclined(String name) {
    return '$name ha rechazado esta invitación.';
  }

  @override
  String inviteCard(String summary, String when) {
    return 'Invitación: $summary, $when';
  }

  @override
  String get inviteFree => 'Libre · sin conflictos';

  @override
  String inviteOverlaps(String name, String time) {
    return 'Coincide con $name $time';
  }

  @override
  String inviteAvailability(String note) {
    return 'Disponibilidad: $note';
  }

  @override
  String inviteAddedTo(String name) {
    return 'añadido a $name';
  }

  @override
  String get settingsCalendars => 'Calendarios';

  @override
  String get calIntro =>
      'Piuma no tiene calendario propio: conecta los que ya usas. Los eventos se quedan allí.';

  @override
  String get calConnected => 'Calendarios conectados';

  @override
  String calSources(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count orígenes',
      one: '1 origen',
    );
    return '$_temp0';
  }

  @override
  String calCalendars(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count calendarios',
      one: '1 calendario',
    );
    return '$_temp0';
  }

  @override
  String get calConnect => 'Conectar un calendario';

  @override
  String get calChoose => 'Elige desde dónde conectar';

  @override
  String get calCalDav => 'CalDAV';

  @override
  String get calCalDavParen => '(iCloud, Fastmail, Nextcloud…)';

  @override
  String get calCalDavSub => 'Servidor, correo y contraseña de aplicación';

  @override
  String get calIcs => 'Suscribirse a una URL .ics';

  @override
  String get calIcsSub => 'Solo lectura, se actualiza solo';

  @override
  String get calCalDavLabel => 'Dirección de correo o servidor CalDAV';

  @override
  String get calCalDavHint =>
      'iCloud necesita una contraseña de aplicación; se guarda cifrada en el llavero del sistema.';

  @override
  String get calIcsLabel => 'URL del calendario .ics';

  @override
  String get calIcsHint =>
      'Los calendarios .ics son de solo lectura: útiles para festivos, deportes, turnos.';

  @override
  String get calUsername => 'Usuario (si no es el correo)';

  @override
  String get calPassword => 'Contraseña';

  @override
  String get calConnectButton => 'Conectar';

  @override
  String get calSubscribe => 'Suscribirse';

  @override
  String get calSuggested =>
      'Las cuentas de correo que has añadido y que ofrecen calendario se sugieren automáticamente';

  @override
  String get calHasCalendar => 'también tiene calendario';

  @override
  String get calDone => 'Conectado';

  @override
  String get calDisconnect => 'Desconectar';

  @override
  String calDisconnectLabel(String name) {
    return 'Desconectar $name';
  }

  @override
  String get calReadOnly => 'solo lectura';

  @override
  String get calInvitesTag => 'invitaciones';

  @override
  String get calShowAvailability => 'Mostrar disponibilidad';

  @override
  String get calAvailabilityShort => 'disponibilidad';

  @override
  String calAvailabilityFor(String name) {
    return 'Mostrar disponibilidad de $name';
  }

  @override
  String get calNone =>
      'Ningún calendario conectado. Las invitaciones siguen funcionando, por correo.';

  @override
  String get calWhenInvite => 'Cuando llega una invitación';

  @override
  String get calAddTo => 'Añadir a';

  @override
  String get calAddToSub => 'Dónde van las invitaciones que aceptas';

  @override
  String get calAddInvitesTo => 'Añadir invitaciones a';

  @override
  String get calNoWritable => 'Ninguno';

  @override
  String get calConflicts =>
      'Buscar conflictos en todos los calendarios conectados';

  @override
  String get calConflictsSub =>
      'Las invitaciones muestran al instante si ya estás ocupado a esa hora.';

  @override
  String get calFooter =>
      'Sin calendarios conectados puedes seguir respondiendo a las invitaciones por correo y abrir el archivo .ics.';

  @override
  String get calStaysHere =>
      'Las conexiones se quedan en este dispositivo; las contraseñas se guardan en el llavero del sistema.';

  @override
  String get calWrongPassword => 'Usuario o contraseña incorrectos.';

  @override
  String get calUnreachable =>
      'No se encontró ningún calendario ahí. Comprueba la dirección.';

  @override
  String get calFailed => 'No se pudo conectar. Inténtalo de nuevo.';

  @override
  String get calUntrusted =>
      'No se leyó un calendario de otro servidor, para proteger tu contraseña';

  @override
  String get calTypeCalDav => 'CalDAV';

  @override
  String get calTypeIcs => 'URL .ics, solo lectura';

  @override
  String get calFromAccount => 'de la cuenta de correo';

  @override
  String foundDateAdd(String when) {
    return 'Añadir $when al calendario';
  }

  @override
  String foundDateAdded(String calendar) {
    return 'Añadido a $calendar';
  }

  @override
  String foundDateAddLabel(String when) {
    return 'Añadir $when al calendario, encontrado en este dispositivo';
  }

  @override
  String foundDateAddedLabel(String when, String calendar) {
    return '$when añadido a $calendar';
  }

  @override
  String get foundOnDevice => 'Encontrado en este dispositivo';

  @override
  String get foundDateNotAdded =>
      'No se pudo añadir al calendario. Inténtalo de nuevo en un momento.';

  @override
  String get calFindDates => 'Sugerir añadir fechas encontradas en los correos';

  @override
  String get calFindDatesSub =>
      'Una pequeña sugerencia junto a la frase, nunca automática.';

  @override
  String get calOnDevice => 'en el dispositivo';

  @override
  String get inShort => 'En breve';

  @override
  String get generatedOnDevice => 'Generado en el dispositivo';

  @override
  String get yourTurn => 'Te toca:';

  @override
  String yourTurnAsks(String name, String words) {
    return '$name escribe “$words”';
  }

  @override
  String get inShortColon => 'En breve:';

  @override
  String get onDevice => 'en el dispositivo';

  @override
  String senderBriefTopic(String topic) {
    return 'sobre todo de “$topic”';
  }

  @override
  String senderBriefCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos este mes',
      one: '1 correo este mes',
    );
    return '$_temp0';
  }

  @override
  String get senderBriefWaiting => 'el último espera tu respuesta';

  @override
  String get searchByType => 'Buscar por tipo';

  @override
  String get frequentContacts => 'Contactos frecuentes';

  @override
  String get recentSearches => 'Búsquedas recientes';

  @override
  String get clearRecent => 'Borrar';

  @override
  String get clearRecentSearches => 'Borrar búsquedas recientes';

  @override
  String get noRecentSearches => 'No hay búsquedas recientes.';

  @override
  String get searchOperatorsHint => 'También puedes escribir operadores';

  @override
  String searchIndexed(int count, String formatted) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          '$formatted correos indexados en este dispositivo · funciona sin conexión',
      one: '1 correo indexado en este dispositivo · funciona sin conexión',
    );
    return '$_temp0';
  }

  @override
  String get searchWithAttachments => 'Con adjuntos';

  @override
  String get searchFromPeople => 'De personas';

  @override
  String searchMailFrom(String name) {
    return 'Buscar correo de $name';
  }

  @override
  String removeRecentSearch(String query) {
    return 'Quitar $query';
  }

  @override
  String get searchAddWords => 'Añadir palabras…';

  @override
  String rowPhotos(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count fotos',
      one: '1 foto',
    );
    return '$_temp0';
  }

  @override
  String rowAttachments(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count adjuntos',
      one: '1 adjunto',
    );
    return '$_temp0';
  }

  @override
  String get senderBlock => 'Bloquear';

  @override
  String get senderBlocked => 'Bloqueado';

  @override
  String showSnoozed(int count) {
    return 'Mostrar pospuestos ($count)';
  }

  @override
  String get hideSnoozed => 'Ocultar pospuestos';

  @override
  String get snoozeNoReply => 'Si nadie responde';

  @override
  String get snoozeNoReplyHint => 'Vuelve en 3 días si no hay respuesta';

  @override
  String get previewClose => 'Cerrar vista previa';

  @override
  String previewMeta(String size, String name) {
    return '$size · de $name';
  }

  @override
  String previewPage(int page, int count) {
    return 'Página $page de $count';
  }

  @override
  String get previewPrevPage => 'Página anterior';

  @override
  String get previewNextPage => 'Página siguiente';

  @override
  String previewOpenEmail(String name) {
    return 'Abrir el correo de $name';
  }

  @override
  String get previewDownloadAll => 'Descargar todo';

  @override
  String previewPhoto(int index, int count) {
    return 'Foto $index de $count · del mismo correo';
  }

  @override
  String get previewPhotos => 'Fotos del correo';

  @override
  String get previewCantShow =>
      'Este archivo no se puede mostrar aquí. Aun así puedes descargarlo.';

  @override
  String previewPageLabel(int page, String name) {
    return 'Página $page de $name';
  }

  @override
  String get vaultParcelsTitle => 'Entregas de paquetes';

  @override
  String get vaultParcelsHint => 'El día de la entrega, solo una vez.';

  @override
  String get vaultDueTitle => 'Vencimientos';

  @override
  String get vaultDueHint =>
      'Facturas y renovaciones, con tres días de antelación.';

  @override
  String get vaultNoticeParcel => 'Tu paquete llega hoy';

  @override
  String get vaultNoticeDueToday => 'Vence hoy';

  @override
  String get vaultNoticeDueTomorrow => 'Vence mañana';

  @override
  String vaultNoticeDueIn(int days) {
    return 'Vence en $days días';
  }

  @override
  String vaultNoticeAround(String time) {
    return 'hacia las $time';
  }

  @override
  String get pickDateTime => 'Elegir fecha y hora';

  @override
  String get previousMonth => 'Mes anterior';

  @override
  String get nextMonth => 'Mes siguiente';

  @override
  String get pickTime => 'Hora';

  @override
  String get pickOtherTime => 'Otra hora';

  @override
  String get pickTimeGone => 'Esa hora ya ha pasado';

  @override
  String snoozeUntilAt(String when) {
    return 'Posponer hasta $when';
  }

  @override
  String scheduleAt(String when) {
    return 'Programar para $when';
  }

  @override
  String get senderNewsletterKind => 'Boletín';

  @override
  String newsletterPerWeek(int count) {
    return 'unos $count a la semana';
  }

  @override
  String newsletterPerMonth(int count) {
    return 'unos $count al mes';
  }

  @override
  String newsletterOpened(int percent) {
    return 'abres el $percent%';
  }

  @override
  String get newsletterUnsubscribed => 'Baja confirmada';

  @override
  String get newsletterClearAsk => '¿borrar también los correos antiguos?';

  @override
  String get newsletterClearYes => 'Sí, borrar';

  @override
  String get newsletterClearNo => 'No';

  @override
  String newsletterCleared(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Baja confirmada · $count correos movidos a la papelera',
      one: 'Baja confirmada · 1 correo movido a la papelera',
    );
    return '$_temp0';
  }

  @override
  String get newsletterKept =>
      'Baja confirmada · los correos antiguos se quedan como están';

  @override
  String get newsletterPageOpened =>
      'Su página de baja está abierta en el navegador';

  @override
  String get moveToNewsletters => 'Mover a Boletines';

  @override
  String get movedToNewsletters => 'Movido a Boletines';

  @override
  String searchFileMeta(String size, String name, String when) {
    return '$size · $name · $when';
  }

  @override
  String get searchHasFiles => 'Tiene adjunto';

  @override
  String get appearanceTitle => 'Apariencia';

  @override
  String get appearanceSubtitle => 'Cómo quieres que se vea tu correo.';

  @override
  String get appearanceTheme => 'Tema';

  @override
  String get themeAutomatic => 'Automático';

  @override
  String get appearanceDensity => 'Densidad';

  @override
  String get densityComfortable => 'Cómoda';

  @override
  String get densityCompact => 'Compacta';

  @override
  String get appearancePreview => 'Vista previa';

  @override
  String previewLines(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count líneas',
      one: '1 línea',
    );
    return '$_temp0';
  }

  @override
  String get readingOpenIn => 'Abrir los correos en';

  @override
  String get readingOpenInHint =>
      'Para los correos con diseño. Puedes cambiar de vista en cada uno, y las imágenes remotas siguen esperando tu permiso.';

  @override
  String get appearanceExample => 'Ejemplo';

  @override
  String get previewDrawnHere => 'Dibujado en este dispositivo';

  @override
  String get previewKeysPages => '← → páginas';

  @override
  String get previewKeysPhotos => '← → fotos';

  @override
  String get meInitials => 'YO';

  @override
  String get threadSummary => 'Resumen';

  @override
  String get signatureSheetTitle => 'Firma';

  @override
  String get signatureManage => 'Gestionar';

  @override
  String get signatureSheetNote =>
      'La firma cambia automáticamente al cambiar la cuenta “De”.';

  @override
  String get readerEmptyTitle => 'Ninguna conversación seleccionada';

  @override
  String readerEmptyHint(String keys) {
    return 'Haz clic en un mensaje para seleccionarlo, o pulsa $keys para seleccionarlos todos.';
  }

  @override
  String get hintMove => 'mover';

  @override
  String get accountConnected => 'Cuenta conectada';

  @override
  String get accountConnectedLead =>
      'Ya puedes empezar a leer: el resto llega mientras usas Piuma.';

  @override
  String get connectedDownloading => 'Descargando, los más recientes primero…';

  @override
  String get connectedUpToDate => 'Al día';

  @override
  String get goToInbox => 'Ir a la bandeja de entrada';

  @override
  String get addAnotherAccount => 'Añadir otra cuenta';

  @override
  String filterFrom(String name) {
    return 'De: $name';
  }

  @override
  String get syncLeftUnderMinute => 'menos de un minuto';

  @override
  String syncLeftMinutes(int n) {
    return 'unos $n min';
  }

  @override
  String syncLeftHours(int n) {
    return 'unas $n h';
  }

  @override
  String phoneSearchSyncing(String hint, String name) {
    return '$hint · sincronizando $name';
  }

  @override
  String sendTomorrowAt(String time) {
    return 'Enviar mañana $time';
  }

  @override
  String get sendOptions => 'Opciones de envío';

  @override
  String get inboxSections => 'Secciones de la bandeja';

  @override
  String get tabPeople => 'Personas';

  @override
  String get tabNotifications => 'Notificaciones';

  @override
  String get zoneNothingNew => 'Nada nuevo';

  @override
  String get tabAll => 'Todos';

  @override
  String get filterUnreadHint => 'Solo los correos con algo sin leer';

  @override
  String get moveToPeople => 'Mover a Personas';

  @override
  String movedToPeople(String sender) {
    return '$sender irá a Personas a partir de ahora';
  }

  @override
  String movedToNotifications(String sender) {
    return '$sender irá a Notificaciones a partir de ahora';
  }

  @override
  String get moveToNotifications => 'Mover a Notificaciones';

  @override
  String tabUnread(String tab, int count) {
    return '$tab, $count sin leer';
  }

  @override
  String get templatesTitle => 'Plantillas';

  @override
  String get templatesSearch => 'Buscar plantillas';

  @override
  String templatesFound(int found, int total) {
    return '$found de $total';
  }

  @override
  String get templatesNone =>
      'Aún no hay plantillas. Guarda lo que escribes como una.';

  @override
  String templatesNoMatch(String query) {
    return 'Ninguna plantilla llamada “$query”';
  }

  @override
  String get templateSaveThis => 'Guardar como plantilla';

  @override
  String get templatesManage => 'Gestionar';

  @override
  String get templateUntitled => 'Plantilla sin título';

  @override
  String templateSavedNote(String name) {
    return 'Guardado como plantilla “$name”';
  }

  @override
  String get templatesSubtitle => 'En este dispositivo, para todas las cuentas';

  @override
  String get templatesNew => 'Nueva plantilla';

  @override
  String get templateNameLabel => 'Nombre';

  @override
  String get templateTextLabel => 'Texto';

  @override
  String templateSubjectLine(String subject) {
    return 'Asunto: $subject';
  }

  @override
  String get templateNoSubject => 'Sin asunto';

  @override
  String get templateSavedAsYouType => 'Se guarda mientras escribes';

  @override
  String get templateNotSaved => 'No se pudo guardar la plantilla';

  @override
  String get accountNameLabel => 'Nombre';

  @override
  String get accountDisplayName => 'Nombre visible';

  @override
  String get accountDisplayNameNone => 'Sin definir';

  @override
  String get accountDefaultSignature => 'Firma predeterminada';

  @override
  String get accountConnection => 'Conexión';

  @override
  String accountWorkingAgo(String ago) {
    return 'Funciona · comprobado $ago';
  }

  @override
  String get accountJustNow => 'ahora mismo';

  @override
  String accountMinutesAgo(int count) {
    return 'hace $count min';
  }

  @override
  String accountAtTime(String time) {
    return 'a las $time';
  }

  @override
  String get accountConnecting => 'Conectando…';

  @override
  String accountCantSignInSince(String time) {
    return 'No puede iniciar sesión desde $time';
  }

  @override
  String get accountPasswordRefused =>
      'El servidor rechazó la contraseña. ¿Ha cambiado?';

  @override
  String get accountCertificateRefused =>
      'Se rechazó el certificado del servidor. Vuelve a iniciar sesión para revisarlo.';

  @override
  String get accountEditServers => 'Editar servidores';

  @override
  String get accountSignInAlert => 'Avisarme cuando no pueda iniciar sesión';

  @override
  String get accountSignInAlertNote =>
      'Un solo aviso, la primera vez que se rechace la contraseña';

  @override
  String get accountRemove => 'Quitar cuenta';

  @override
  String accountRemoveTitle(String name) {
    return '¿Quitar $name de este dispositivo?';
  }

  @override
  String get accountRemoveNote =>
      'Su correo se borra de aquí. En el servidor todo se queda como está.';

  @override
  String get accountRemoveConfirm => 'Quitar';

  @override
  String accountRemoveBlocked(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          '$count mensajes escritos aquí aún no han salido. Envíalos o bórralos y luego quita la cuenta.',
      one: '1 mensaje escrito aquí aún no ha salido. Envíalo o bórralo y luego quita la cuenta.',
    );
    return '$_temp0';
  }

  @override
  String get accountUnsentDraft => 'Borrador en este dispositivo';

  @override
  String get accountUnsentSendNow => 'Enviar ahora';

  @override
  String get accountUnsentSaveNow => 'Guardar ahora';

  @override
  String get accountUnsentFailed =>
      'No ha funcionado. Comprueba la conexión y vuelve a intentarlo, o bórralo.';

  @override
  String get updatingMail => 'Actualizando tu correo';

  @override
  String get updatingMailNote =>
      'Piuma se ha actualizado y está preparando tu correo. Solo pasa una vez, y cerrar la app mientras tanto no hace perder nada.';

  @override
  String get storageTitle => 'Almacenamiento';

  @override
  String get storageSubtitle =>
      'El correo guardado en este dispositivo. En el servidor sigue todo.';

  @override
  String storageTotal(String size) {
    return '$size en este dispositivo';
  }

  @override
  String storageAccountLine(int count, String size) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos',
      one: '1 correo',
    );
    return '$_temp0 · $size guardados para leer sin conexión';
  }

  @override
  String get storageClear => 'Vaciar el correo en caché';

  @override
  String get storageClearing => 'Vaciando…';

  @override
  String storageBackup(String size) {
    return 'De ello, $size es una copia de antes de la última actualización, que se quita en el próximo inicio.';
  }

  @override
  String get storageClearFailed =>
      'No se pudo vaciar el correo guardado. Vuelve a intentarlo.';

  @override
  String get storageNoRoom =>
      'Correo guardado vaciado. No hay espacio libre suficiente para reducir el archivo ahora: Piuma reutiliza el espacio.';

  @override
  String storageClearTitle(String name) {
    return '¿Vaciar el correo en caché de $name?';
  }

  @override
  String get storageClearNote =>
      'Los mensajes completos y las imágenes guardados para leer sin conexión se quitan de este dispositivo. Las listas siguen, la búsqueda sigue encontrando sus palabras, el correo sigue en el servidor y un mensaje se descarga de nuevo al abrirlo. Primero se van los correos antiguos que una búsqueda encontró en el servidor, salvo los que destacaste o etiquetaste: al buscar de nuevo los encuentras allí.';

  @override
  String get storageKeep =>
      'Guardar los mensajes completos para leer sin conexión';

  @override
  String get storageKeepHint =>
      'Los más antiguos se descargan de nuevo al abrirlos. La búsqueda sigue encontrando sus palabras.';

  @override
  String get storageKeepMonth => '1 mes';

  @override
  String get storageKeepMonths => '3 meses';

  @override
  String get storageKeepYear => '1 año';

  @override
  String get storageKeepAlways => 'Siempre';

  @override
  String get accountServersTitle => 'Servidores';

  @override
  String get accountServersSave => 'Guardar';

  @override
  String get accountServersChecking => 'Comprobando…';

  @override
  String accountDetailsLabel(String name, String email) {
    return '$name, $email';
  }

  @override
  String noticeSignInTitle(String name) {
    return '$name no puede iniciar sesión';
  }

  @override
  String get orStartFrom => 'O empieza desde';

  @override
  String needsAppPassword(String provider) {
    return '$provider necesita una contraseña de aplicación';
  }

  @override
  String get fastmailNeedsToken => 'Fastmail necesita un token de API';

  @override
  String get gmailStep1 =>
      'Activa la verificación en dos pasos en tu cuenta de Google.';

  @override
  String get gmailStep2 =>
      'Abre Contraseñas de aplicaciones y crea una llamada “Piuma”.';

  @override
  String get gmailStep3 => 'Pega aquí las 16 letras.';

  @override
  String get openAppPasswords => 'Abrir Contraseñas de aplicaciones';

  @override
  String get icloudStep1 =>
      'Activa la autenticación de doble factor en tu cuenta de Apple.';

  @override
  String get icloudStep2 =>
      'En Inicio de sesión y seguridad, abre Contraseñas específicas de apps y crea una llamada “Piuma”.';

  @override
  String get icloudStep3 => 'Pégala aquí.';

  @override
  String get openAppleAccount => 'Abrir cuenta de Apple';

  @override
  String get fastmailStep1 =>
      'En Ajustes, abre Privacidad y seguridad y luego Gestionar tokens de API.';

  @override
  String get fastmailStep2 =>
      'Crea un token llamado “Piuma” con acceso a Email y Email submission.';

  @override
  String get fastmailStep3 => 'Pégalo aquí.';

  @override
  String get openApiTokens => 'Abrir tokens de API';

  @override
  String get appPassword => 'Contraseña de aplicación';

  @override
  String get apiToken => 'Token de API';

  @override
  String get verifiedSenderSetting => 'Mostrar remitente verificado';

  @override
  String get verifiedSenderSettingHint =>
      'Marca los remitentes que tu servidor de correo comprobó con DKIM, SPF y DMARC.';

  @override
  String get verifiedBadge => 'Verificado';

  @override
  String get verifiedSenderLabel => 'Remitente verificado';

  @override
  String get newFolder => 'Nueva carpeta';

  @override
  String get newFolderName => 'Nombre de la nueva carpeta';

  @override
  String get create => 'Crear';

  @override
  String get newFolderFailed =>
      'El servidor no creó la carpeta. Prueba con otro nombre.';

  @override
  String get groupsTitle => 'Grupos';

  @override
  String get groupsSubtitle =>
      'Reúne direcciones de distintas cuentas y dominios. Cada grupo tiene su color, su firma y, si quieres, su propia bandeja.';

  @override
  String get groupsNone =>
      'Aún no hay grupos. Un grupo reúne direcciones, incluso de cuentas distintas, bajo un color y una firma.';

  @override
  String groupsCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count',
      zero: 'Ninguno',
    );
    return '$_temp0';
  }

  @override
  String groupAddresses(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count direcciones',
      one: '1 dirección',
    );
    return '$_temp0';
  }

  @override
  String get groupSignatureShort => 'Firma';

  @override
  String get groupSendFromShort => 'Enviar desde';

  @override
  String get groupNoSignature => 'Ninguna';

  @override
  String get groupName => 'Nombre del grupo';

  @override
  String get groupColor => 'Color del grupo';

  @override
  String get groupAddressesHeading => 'Direcciones';

  @override
  String get groupAccount => 'Cuenta';

  @override
  String get groupAlias => 'Alias';

  @override
  String groupAccountNote(String name) {
    return 'Cuenta $name';
  }

  @override
  String groupAliasNote(String email) {
    return 'en $email';
  }

  @override
  String groupRemoveAddress(String email) {
    return 'Quitar $email del grupo';
  }

  @override
  String get groupAddAddress => 'Añadir dirección';

  @override
  String get groupDefaultSignature => 'Firma predeterminada';

  @override
  String get groupSendFrom => 'Enviar correos nuevos desde';

  @override
  String get groupSeparateInbox => 'Bandeja separada';

  @override
  String get groupSeparateOn =>
      'Tiene su propio elemento en la barra lateral. También sigue en la bandeja unificada.';

  @override
  String get groupSeparateOff =>
      'Sus correos solo están en la bandeja unificada.';

  @override
  String get groupNotifyOn => 'Sigue tus reglas de notificaciones.';

  @override
  String get groupNotifyOff => 'Sin avisos para este grupo.';

  @override
  String get groupReplyAsWritten =>
      'Responder siempre desde la dirección a la que escribieron';

  @override
  String groupReplyOn(String email) {
    return 'Si alguien escribe a $email, tu respuesta sale de $email, con la firma de ese grupo.';
  }

  @override
  String get groupReplyOnAny =>
      'Si alguien escribe a uno de tus alias, tu respuesta sale de él, con la firma de su grupo.';

  @override
  String get groupReplyOff =>
      'Las respuestas salen de la dirección predeterminada del grupo.';

  @override
  String get groupNew => 'Nuevo grupo';

  @override
  String get groupNewName => 'Nuevo grupo';

  @override
  String get groupDelete => 'Eliminar grupo';

  @override
  String groupDeleteAsk(String name) {
    return '¿Eliminar $name?';
  }

  @override
  String get groupDeleteNote =>
      'Sus direcciones se quedan en sus cuentas; solo se elimina el grupo.';

  @override
  String get groupYourAddresses => 'Tus direcciones';

  @override
  String get groupMovesHere => 'En otro grupo: se mueve aquí';

  @override
  String get groupFoundInSent => 'Encontrada en tu correo enviado';

  @override
  String get groupNewAlias => 'Nuevo alias';

  @override
  String get groupNewAliasHint => 'nombre@dominio.com';

  @override
  String get groupAliasOn => 'en';

  @override
  String get groupAddAlias => 'Añadir';

  @override
  String get groupAliasInvalid => 'Eso no parece una dirección de correo.';

  @override
  String get fromAutomatic => 'Automático';

  @override
  String fromAutomaticWhy(String name, String email) {
    return 'Elegida porque $name escribió a $email';
  }

  @override
  String rowWrittenTo(String email) {
    return 'a $email';
  }

  @override
  String get groupsAll => 'Todos los grupos';

  @override
  String groupExpand(String name) {
    return 'Expandir $name';
  }

  @override
  String groupCollapse(String name) {
    return 'Contraer $name';
  }

  @override
  String groupUnreadLine(int addresses, int unread) {
    String _temp0 = intl.Intl.pluralLogic(
      addresses,
      locale: localeName,
      other: '$addresses direcciones',
      one: '1 dirección',
    );
    return '$_temp0 · $unread sin leer';
  }

  @override
  String groupsAllLine(int groups, int addresses, int unread) {
    String _temp0 = intl.Intl.pluralLogic(
      groups,
      locale: localeName,
      other: '$groups grupos',
      one: '1 grupo',
    );
    String _temp1 = intl.Intl.pluralLogic(
      addresses,
      locale: localeName,
      other: '$addresses direcciones',
      one: '1 dirección',
    );
    return '$_temp0 · $_temp1 · $unread sin leer';
  }

  @override
  String groupOnly(String email) {
    return 'Solo $email';
  }

  @override
  String groupOnlyClear(String email) {
    return 'Solo $email. Mostrar todo el grupo';
  }

  @override
  String get groupSheetTitle => 'Mostrar';

  @override
  String groupSheetLine(int addresses, int groups) {
    String _temp0 = intl.Intl.pluralLogic(
      addresses,
      locale: localeName,
      other: '$addresses direcciones',
      one: '1 dirección',
    );
    String _temp1 = intl.Intl.pluralLogic(
      groups,
      locale: localeName,
      other: '$groups grupos',
      one: '1 grupo',
    );
    return '$_temp0 · $_temp1';
  }

  @override
  String get groupSheetLabel => 'Elegir grupo';

  @override
  String get groupManage => 'Gestionar grupos';

  @override
  String get groupTitleAll => 'Grupo: todos. Cambiar grupo';

  @override
  String groupTitleOne(String name) {
    return 'Grupo: $name. Cambiar grupo';
  }

  @override
  String get syncTitle => 'Dispositivos y sincronización';

  @override
  String get syncSubtitle =>
      'Tus ajustes en todos tus dispositivos, con cifrado de extremo a extremo';

  @override
  String get syncOff => 'Desactivada · solo este dispositivo';

  @override
  String get syncOffBody =>
      'Ten tus cuentas, grupos, firmas y ajustes en todos tus dispositivos. Se cifran aquí y se guardan en una carpeta oculta de uno de tus buzones. Sin servidor.';

  @override
  String get syncOffNote =>
      'Las contraseñas solo viajan dentro de la copia cifrada.';

  @override
  String get syncStoreIn => 'Guardarla en';

  @override
  String get syncMailbox => 'Buzón de sincronización';

  @override
  String get syncMoving => 'Moviendo…';

  @override
  String get syncFailTaken =>
      'Ese buzón ya contiene otro espacio de sincronización.';

  @override
  String get syncTurnOn => 'Activar sincronización';

  @override
  String get syncAllSynced => 'Todo sincronizado';

  @override
  String get syncNotYet => 'Aún no sincronizado';

  @override
  String syncOnBody(String name) {
    return 'Cuentas, grupos, firmas y ajustes se cifran y se guardan en tu buzón de $name. Sin servidor.';
  }

  @override
  String syncOnLine(String email) {
    return '$email · carpeta oculta · cifrado de extremo a extremo';
  }

  @override
  String get syncDevices => 'Dispositivos vinculados';

  @override
  String get syncThisDevice => 'Este dispositivo';

  @override
  String get syncActiveNow => 'Activo ahora';

  @override
  String syncActive(String ago) {
    return 'Activo $ago';
  }

  @override
  String syncHoursAgo(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'hace $count horas',
      one: 'hace 1 hora',
    );
    return '$_temp0';
  }

  @override
  String get syncYesterday => 'ayer';

  @override
  String syncDaysAgo(int count) {
    return 'hace $count días';
  }

  @override
  String get syncUnlink => 'Desvincular';

  @override
  String syncUnlinkName(String name) {
    return 'Desvincular $name';
  }

  @override
  String syncUnlinkAsk(String name) {
    return '¿Desvincular $name?';
  }

  @override
  String get syncUnlinkNote =>
      'Conserva lo que tiene ahora, pero ya no recibirá cambios. Tu frase de recuperación también cambia: anotarás la nueva.';

  @override
  String get syncLinkNew => 'Vincular un dispositivo nuevo';

  @override
  String syncLinkBody(String email) {
    return 'En el dispositivo nuevo, abre Piuma, elige “Ya uso Piuma en otro dispositivo” e inicia sesión en $email. Mostrará 6 cifras, y este dispositivo te las pedirá.';
  }

  @override
  String get syncLinkWaiting => 'Esperando al dispositivo nuevo…';

  @override
  String get syncLinkScan =>
      'En el teléfono nuevo, abre Piuma, elige “Ya uso Piuma en otro dispositivo” y escanea este código.';

  @override
  String get syncLinkQrLabel => 'Código QR para vincular un dispositivo nuevo';

  @override
  String syncLinkNewCode(String waiting, String time) {
    return '$waiting · código nuevo en $time';
  }

  @override
  String syncLinkNoCamera(String email) {
    return '¿Sin cámara? Inicia sesión en $email en el dispositivo nuevo: mostrará 6 cifras, y este dispositivo te las pedirá.';
  }

  @override
  String syncLinked(String name) {
    return '$name vinculado';
  }

  @override
  String get syncPhraseRow => 'Frase de recuperación';

  @override
  String get syncPhraseRowLine =>
      'Abre tu espacio si pierdes todos los dispositivos';

  @override
  String get syncShow => 'Mostrar';

  @override
  String get syncPhraseTitle => 'Tu frase de recuperación';

  @override
  String get syncPhraseBody =>
      'Si pierdes todos tus dispositivos, estas 24 palabras son la única forma de volver a tu espacio. Escríbelas en papel y guárdalas bien. Piuma no puede recuperarlas por ti.';

  @override
  String get syncPhraseNewTitle => 'Tu nueva frase de recuperación';

  @override
  String syncPhraseNewBody(String name) {
    return '$name ya no puede abrir tu espacio, y la frase anterior ya no sirve. Escribe en papel estas 24 palabras en su lugar.';
  }

  @override
  String get syncPhraseWarn =>
      'Quien tenga estas palabras puede leer tu espacio.';

  @override
  String get syncPhraseDone => 'Ya las he anotado';

  @override
  String syncPhraseWord(int index, String word) {
    return '$index. $word';
  }

  @override
  String syncAskTitle(String kind) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'phone': 'Un teléfono nuevo quiere conectarse',
      'tablet': 'Una tableta nueva quiere conectarse',
      'other': 'Un ordenador nuevo quiere conectarse',
    });
    return '$_temp0';
  }

  @override
  String syncAskLine(String name, String ago) {
    return '$name · lo pidió $ago';
  }

  @override
  String syncAskCode(String kind) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'phone': 'Introduce las 6 cifras que muestra el teléfono.',
      'tablet': 'Introduce las 6 cifras que muestra la tableta.',
      'other': 'Introduce las 6 cifras que muestra el ordenador.',
    });
    return '$_temp0';
  }

  @override
  String get syncAskDigits => 'Las 6 cifras';

  @override
  String get syncNotMe => 'No soy yo';

  @override
  String get syncAskWrong =>
      'Esas cifras no coinciden. Compruébalas en el otro dispositivo e introdúcelas de nuevo.';

  @override
  String get syncAskWaiting =>
      'Aprobado. Esperando a que el otro dispositivo termine…';

  @override
  String get syncAskNotJoined =>
      'El otro dispositivo no se ha vinculado. Si las cifras eran incorrectas, empieza de nuevo desde allí.';

  @override
  String get syncApprove => 'Aprobar';

  @override
  String get syncApproving => 'Aprobando…';

  @override
  String syncFailOffline(String email) {
    return 'No se pudo contactar con $email. Inténtalo de nuevo cuando tengas conexión.';
  }

  @override
  String get syncFailExpired =>
      'La solicitud ha caducado. Pídela de nuevo desde el dispositivo nuevo.';

  @override
  String get syncFailOther => 'Algo salió mal. Inténtalo de nuevo.';

  @override
  String get syncRowOn => 'Activada';

  @override
  String get syncRowOff => 'Desactivada';

  @override
  String get pairAlready => 'Ya uso Piuma en otro dispositivo';

  @override
  String get pairAlreadyShort => 'Ya uso Piuma';

  @override
  String get pairAlreadyOn =>
      'Inicia sesión en uno de tus buzones. Si contiene tu espacio, después vincularás este dispositivo.';

  @override
  String get pairLinkTitle => 'Vincular este teléfono';

  @override
  String get pairLinkBody =>
      'En el ordenador, abre Ajustes › Dispositivos y sincronización › Vincular un dispositivo nuevo y escanea el código que muestra.';

  @override
  String get pairScan => 'Escanear código';

  @override
  String get pairSignInInstead => 'Iniciar sesión';

  @override
  String get pairScanHint => 'Apunta al código del ordenador';

  @override
  String get pairScanWhere =>
      'Ajustes › Dispositivos y sincronización › Vincular un dispositivo nuevo';

  @override
  String get pairNoCamera =>
      'Piuma no puede usar la cámara. Permítelo en los ajustes del sistema o inicia sesión.';

  @override
  String get pairLastStep => 'Un último paso';

  @override
  String get pairLastStepBody =>
      'Inicia sesión en el buzón que guarda tu espacio. Las otras cuentas llegan solas.';

  @override
  String get pairConfirmsOwn =>
      'El ordenador lo confirma solo: es él quien te mostró el código.';

  @override
  String get pairLink => 'Vincular';

  @override
  String get pairLinking => 'Vinculando…';

  @override
  String get pairFoundTitle => 'Hemos encontrado tu espacio';

  @override
  String pairFoundBody(String email) {
    return 'El buzón $email contiene una copia cifrada de tus ajustes. Solo tus dispositivos pueden leerla.';
  }

  @override
  String pairAccounts(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'cuentas',
      one: 'cuenta',
    );
    return '$_temp0';
  }

  @override
  String pairGroups(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'grupos',
      one: 'grupo',
    );
    return '$_temp0';
  }

  @override
  String pairSignatures(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'firmas',
      one: 'firma',
    );
    return '$_temp0';
  }

  @override
  String pairEncrypted(String when) {
    return 'Cifrado de extremo a extremo · actualizado $when';
  }

  @override
  String pairConfirmFrom(String name, String ago) {
    return 'Por seguridad, confirma desde un dispositivo ya vinculado: $name, activo $ago.';
  }

  @override
  String get pairShowCode => 'Mostrar código';

  @override
  String get pairUsePhrase => 'Usar frase de recuperación';

  @override
  String pairCodeTitle(String kind) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'phone': 'Confirma en tu teléfono',
      'tablet': 'Confirma en tu tableta',
      'other': 'Confirma en tu ordenador',
    });
    return '$_temp0';
  }

  @override
  String pairCodeBody(String name) {
    return 'Abre Ajustes › Dispositivos y sincronización en $name e introduce el código.';
  }

  @override
  String pairCodeLabel(String digits) {
    return 'Código $digits';
  }

  @override
  String pairExpiresIn(String time) {
    return 'Caduca en $time';
  }

  @override
  String pairWaiting(String name) {
    return 'Esperando a que $name confirme…';
  }

  @override
  String pairStep1(String name, String title) {
    return '$name mostrará “$title”';
  }

  @override
  String get pairStep2 => 'Introduce las 6 cifras y toca Aprobar';

  @override
  String get pairExpired => 'El código ha caducado.';

  @override
  String pairRefused(String name) {
    return '$name dijo que no eras tú.';
  }

  @override
  String get pairWrongCode => 'El código introducido allí no era este.';

  @override
  String get pairNewCode => 'Mostrar un código nuevo';

  @override
  String get pairPhraseTitle => 'Frase de recuperación';

  @override
  String get pairPhraseBody =>
      'Escribe las 24 palabras que anotaste, en orden, separadas por espacios.';

  @override
  String pairPhraseCount(int count) {
    return '$count de 24 palabras';
  }

  @override
  String get pairPhraseWrong =>
      'Estas palabras no abren tu espacio. Revísalas e inténtalo de nuevo.';

  @override
  String get pairPhraseOld =>
      'Esta frase de recuperación fue reemplazada: tu espacio recibió una más nueva cuando se desvinculó un dispositivo o uno desactivó la sincronización. Usa la frase más reciente, o un código de un dispositivo vinculado.';

  @override
  String get pairConflict =>
      'Dos de tus dispositivos se quitaron el uno al otro, así que aún no puedes unirte a este espacio. Cambia la contraseña del buzón que lo contiene, sincroniza un dispositivo que aún tengas y vuelve a intentarlo.';

  @override
  String get pairContinue => 'Continuar';

  @override
  String pairDoneTitle(String kind) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'phone': 'Teléfono vinculado',
      'tablet': 'Tableta vinculada',
      'other': 'Ordenador vinculado',
    });
    return '$_temp0';
  }

  @override
  String get pairDoneBody => 'Esto es lo que ha llegado de tu espacio cifrado.';

  @override
  String get pairDoneAccounts => 'Cuentas';

  @override
  String get pairDoneGroups => 'Grupos';

  @override
  String get pairDoneSettings => 'Firmas y ajustes sincronizados';

  @override
  String get pairSynced => 'Sincronizado';

  @override
  String pairStepOf(int step) {
    return 'Paso $step de 3';
  }

  @override
  String pairTodayAt(String time) {
    return 'hoy a las $time';
  }

  @override
  String pairYesterdayAt(String time) {
    return 'ayer a las $time';
  }

  @override
  String pairOnDay(String day) {
    return 'el $day';
  }

  @override
  String get keyOpenWindow => 'abrir en una ventana nueva';

  @override
  String syncedOnDevices(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Sincronizado en $count dispositivos',
      one: 'Sincronizado en 1 dispositivo',
    );
    return '$_temp0';
  }

  @override
  String get newslettersReadWeek =>
      'Cuando un boletín se leyó hace más de 7 días';

  @override
  String get newslettersBuiltIn => 'Integrada · todas las cuentas';

  @override
  String get syncTurnOff => 'Desactivar la sincronización en este dispositivo';

  @override
  String get syncTurnOffAsk =>
      '¿Desactivar la sincronización en este dispositivo?';

  @override
  String syncTurnOffOne(String name) {
    return 'Este dispositivo sale de tu espacio y deja de recibir cambios. Sus cuentas y su correo se quedan aquí. $name sigue sincronizando.';
  }

  @override
  String syncTurnOffMany(String names) {
    return 'Este dispositivo sale de tu espacio y deja de recibir cambios. Sus cuentas y su correo se quedan aquí. $names siguen sincronizando.';
  }

  @override
  String syncTurnOffLast(String email) {
    return 'Este dispositivo sale de tu espacio y deja de recibir cambios. Sus cuentas y su correo se quedan aquí. Es tu único dispositivo: la copia cifrada en $email también se elimina.';
  }

  @override
  String get syncTurnOffButton => 'Desactivar sincronización';

  @override
  String get listAnd => 'y';

  @override
  String get composeDropFiles => 'Suelta para adjuntar';

  @override
  String get serverType => 'Tipo de servidor';

  @override
  String get imapAndSmtp => 'IMAP y SMTP';

  @override
  String get jmapServer => 'Servidor JMAP';

  @override
  String get jmapServerHint =>
      'El nombre del servidor, o la dirección completa de su sesión JMAP.';

  @override
  String get jmapSignsIn =>
      'Un solo servidor lee, envía y trae el correo nuevo. Inicias sesión con tu dirección.';

  @override
  String get shortcutsTitle => 'Atajos';

  @override
  String shortcutsLine(String keys) {
    return 'Solo lo esencial. Todo lo demás está en $keys.';
  }

  @override
  String get shortcutsTable => 'Atajos de teclado';

  @override
  String get shortcutPalette => 'Paleta de comandos';

  @override
  String get actionForward => 'Reenviar';

  @override
  String forwardBlock(String from, String date, String to, String subject) {
    return '---------- Mensaje reenviado ----------\nDe: $from\nFecha: $date\nPara: $to\nAsunto: $subject';
  }

  @override
  String forwardDate(String date, String time) {
    return '$date a las $time';
  }

  @override
  String get folderWaiting => 'En espera';

  @override
  String waitingSummary(int count) {
    return '$count enviados · aún sin respuesta';
  }

  @override
  String get waitingNoReply => 'Aún sin respuesta';

  @override
  String get waitingTo => 'Para ';

  @override
  String waitingDays(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count días',
      one: '1 día',
    );
    return '$_temp0';
  }

  @override
  String get waitingToday => 'hoy';

  @override
  String get waitingYesterday => 'ayer';

  @override
  String waitingLine(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos enviados esperan respuesta',
      one: '1 correo enviado espera respuesta',
    );
    return '$_temp0';
  }

  @override
  String get writeAgain => 'Escribir de nuevo';

  @override
  String get stopWaiting => 'Dejar de esperar';

  @override
  String get stoppedWaiting => 'Fuera de En espera. Se queda en Enviados.';

  @override
  String get remindMe => 'Recordármelo';

  @override
  String get remindTitle => 'Recordármelo si nadie responde';

  @override
  String get remindTomorrow => 'Mañana';

  @override
  String remindInDays(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'En $count días',
      one: 'En 1 día',
    );
    return '$_temp0';
  }

  @override
  String get remindNextWeek => 'La semana que viene';

  @override
  String get remindPickDate => 'Elegir una fecha…';

  @override
  String get remindNever => 'No recordármelo';

  @override
  String remindChipToday(String time) {
    return 'Recordármelo a las $time';
  }

  @override
  String get remindChipTomorrow => 'Recordármelo mañana';

  @override
  String remindChipInDays(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Recordármelo en $count días',
      one: 'Recordármelo en 1 día',
    );
    return '$_temp0';
  }

  @override
  String remindChipOn(String date) {
    return 'Recordármelo el $date';
  }

  @override
  String remindAt(String when) {
    return 'Recordármelo $when';
  }

  @override
  String remindNoReply(String name) {
    return 'Sin respuesta de $name';
  }

  @override
  String get remindSentToday => 'enviado hoy';

  @override
  String get remindSentYesterday => 'enviado ayer';

  @override
  String remindSentDaysAgo(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'enviado hace $count días',
      one: 'enviado hace 1 día',
    );
    return '$_temp0';
  }

  @override
  String get senderSharedFiles => 'Adjuntos compartidos';

  @override
  String senderFileCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count adjuntos',
      one: '1 adjunto',
    );
    return '$_temp0';
  }

  @override
  String get senderNoFiles => 'Aún no hay adjuntos suyos.';

  @override
  String get senderAddresses => 'Direcciones';

  @override
  String senderAddressNote(String account, int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos',
      one: '1 correo',
    );
    return '$account · $_temp0';
  }

  @override
  String get senderCopyAddress => 'Copiar dirección';

  @override
  String get senderContent => 'Contenido del remitente';

  @override
  String folderReorder(String name) {
    return 'Arrastra para reordenar $name';
  }

  @override
  String get folderMoveUp => 'Subir';

  @override
  String get folderMoveDown => 'Bajar';

  @override
  String get newslettersUnopened => 'Boletines';

  @override
  String get newslettersUnopenedFor => ' sin abrir durante ';

  @override
  String get newslettersUnopenedDays => '30 días';

  @override
  String newslettersNightly(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos archivados',
      one: '1 correo archivado',
      zero: 'todas las cuentas',
    );
    return 'Cada noche · $_temp0';
  }

  @override
  String get calSynced =>
      'Las conexiones se sincronizan en todos tus dispositivos; las contraseñas viajan cifradas y se quedan en el llavero del sistema.';

  @override
  String calUpdatesHours(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'se actualiza cada $count horas',
      one: 'se actualiza cada hora',
    );
    return '$_temp0';
  }

  @override
  String calUpdatesDays(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'se actualiza cada $count días',
      one: 'se actualiza a diario',
    );
    return '$_temp0';
  }

  @override
  String get calUpdatesWeekly => 'se actualiza cada semana';

  @override
  String get showOriginalLayout => 'Mostrar diseño original';

  @override
  String get originalLayout => 'Diseño original';

  @override
  String get originalLayoutBar =>
      'Diseño original · imágenes y enlaces siguen tus ajustes de privacidad';

  @override
  String get backToReadingView => 'Volver a la vista de lectura';

  @override
  String get readingView => 'Vista de lectura';

  @override
  String get replyFromLabel => 'Responder desde';

  @override
  String get senderReadsNoReplies => 'Este remitente no lee las respuestas';

  @override
  String replyFromSignature(String name) {
    return 'firma $name';
  }

  @override
  String get noticeReplyHint => 'Escribe una respuesta…';

  @override
  String get labelsHeading => 'Etiquetas';

  @override
  String get labelsSection => 'ETIQUETAS';

  @override
  String get labelAction => 'Etiqueta';

  @override
  String get labelAdd => '+ Etiqueta';

  @override
  String get labelNew => 'Nueva etiqueta';

  @override
  String get labelFind => 'Busca o crea una etiqueta';

  @override
  String labelCreate(String name) {
    return 'Crear “$name”';
  }

  @override
  String labelRemove(String name) {
    return 'Quitar la etiqueta $name';
  }

  @override
  String labelEmails(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos',
      one: '1 correo',
    );
    return '$_temp0';
  }

  @override
  String labelAccounts(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count cuentas',
      one: '1 cuenta',
    );
    return '$_temp0';
  }

  @override
  String labelsLocalNote(String account) {
    return '$account no guarda etiquetas en el servidor, así que sus etiquetas se quedan en este dispositivo.';
  }

  @override
  String get hintLabel => 'etiqueta';

  @override
  String get labelName => 'Nombre de la etiqueta';

  @override
  String get labelEdit => 'Editar etiqueta';

  @override
  String get labelSave => 'Guardar';

  @override
  String get labelCreateButton => 'Crear';

  @override
  String get labelDelete => 'Eliminar etiqueta';

  @override
  String get labelDeleteNote =>
      'Se quita de todos los correos; los correos se quedan donde están.';

  @override
  String get labelColorAmber => 'Ámbar';

  @override
  String get labelColorTeal => 'Verde azulado';

  @override
  String get labelColorCoral => 'Coral';

  @override
  String get labelColorBlue => 'Azul';

  @override
  String get labelColorViolet => 'Violeta';

  @override
  String get labelMenu => 'Etiqueta…';

  @override
  String get foldersAndLabelsHeading => 'Carpetas y etiquetas';

  @override
  String get labelsCardTitle => 'Etiquetas';

  @override
  String get labelsCardDetail => 'compartidas entre todas las cuentas';

  @override
  String get labelsNone => 'Aún no hay etiquetas.';

  @override
  String foldersCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count carpetas',
      one: '1 carpeta',
    );
    return '$_temp0';
  }

  @override
  String labelsCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count etiquetas',
      one: '1 etiqueta',
    );
    return '$_temp0';
  }

  @override
  String get senderPicturesSetting => 'Fotos de remitentes';

  @override
  String get senderPicturesSettingHint =>
      'Fotos de tus contactos y logotipos verificados de empresas en lugar de las letras.';

  @override
  String get websiteIconsSetting => 'Iconos de sitios web';

  @override
  String get websiteIconsSettingHint =>
      'Para empresas sin logotipo. Cada sitio web ve tu dirección IP una vez.';

  @override
  String tabletInboxUnread(int count) {
    return 'Bandeja de entrada, $count sin leer';
  }

  @override
  String tabletAccount(String name, String email) {
    return 'Cuenta $name, $email';
  }

  @override
  String get tabletSearch => 'Buscar correo';

  @override
  String get tabletSearchHint => 'Busca o ejecuta un comando';

  @override
  String get vaultTrackParcel => 'Seguir paquete';

  @override
  String get vaultTrackingCopied => 'Número de seguimiento copiado';

  @override
  String get vaultNeedsYou => 'Te necesita';

  @override
  String get vaultNext => 'Próximo';

  @override
  String get vaultOnTheWay => 'En camino';

  @override
  String get vaultEverything => 'Todo';

  @override
  String vaultNeedCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count cosas te necesitan',
      one: '1 cosa te necesita',
    );
    return '$_temp0';
  }

  @override
  String vaultTodayKind(String kind) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'flight': 'un vuelo hoy',
      'train': 'un tren hoy',
      'ferry': 'un ferri hoy',
      'bus': 'un autobús hoy',
      'stay': 'un check-in hoy',
      'parking': 'aparcamiento hoy',
      'car': 'un coche de alquiler hoy',
      'event': 'un evento hoy',
      'table': 'una mesa hoy',
      'other': 'una reserva hoy',
    });
    return '$_temp0';
  }

  @override
  String vaultLegKind(String kind) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'flight': 'Vuelo',
      'train': 'Tren',
      'ferry': 'Ferri',
      'bus': 'Autobús',
      'stay': 'Check-in',
      'parking': 'Aparcamiento',
      'car': 'Coche de alquiler',
      'event': 'Evento',
      'table': 'Mesa',
      'other': 'Reserva',
    });
    return '$_temp0';
  }

  @override
  String get vaultCatParcels => 'Paquetes';

  @override
  String get vaultCatSpending => 'Gastos';

  @override
  String get vaultCatTrips => 'Viajes';

  @override
  String get vaultCatSales => 'Ventas';

  @override
  String get vaultCatSubscriptions => 'Suscripciones';

  @override
  String get vaultCatReturns => 'Devoluciones y garantía';

  @override
  String get vaultCatDeadlines => 'Plazos';

  @override
  String get vaultCatBookings => 'Reservas';

  @override
  String get vaultCatVouchers => 'Tarjetas regalo y códigos';

  @override
  String get vaultCatDocuments => 'Documentos';

  @override
  String vaultOnWayCount(int count) {
    return '$count en camino';
  }

  @override
  String vaultToPickUp(int count) {
    return '$count por recoger';
  }

  @override
  String vaultDeliveredCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count entregados',
      one: '1 entregado',
    );
    return '$_temp0';
  }

  @override
  String vaultMonthMoney(String month, String money) {
    return '$month · $money';
  }

  @override
  String get vaultOnTripNow => 'De viaje ahora';

  @override
  String vaultNextWhen(String when) {
    return 'Próximo: $when';
  }

  @override
  String vaultPastCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count viajes pasados',
      one: '1 viaje pasado',
    );
    return '$_temp0';
  }

  @override
  String vaultToShipCount(int count) {
    return '$count por enviar';
  }

  @override
  String vaultSoldCount(int count) {
    return '$count vendidos';
  }

  @override
  String vaultPlansLine(int count, String money) {
    return '$count · $money al mes';
  }

  @override
  String vaultPlansCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count planes',
      one: '1 plan',
    );
    return '$_temp0';
  }

  @override
  String vaultReturnUntil(int count, String day) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count devoluciones, la primera hasta el $day',
      one: '1 devolución hasta el $day',
    );
    return '$_temp0';
  }

  @override
  String vaultWarrantyCount(int count) {
    return '$count en garantía';
  }

  @override
  String vaultCodesCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count códigos',
      one: '1 código',
    );
    return '$_temp0';
  }

  @override
  String vaultCountMoney(int count, String money) {
    return '$count · $money';
  }

  @override
  String vaultTitleWhen(String title, String when) {
    return '$title · $when';
  }

  @override
  String vaultNeedFailed(String who) {
    return 'Pago fallido · $who';
  }

  @override
  String get vaultPaymentFailed => 'Pago fallido';

  @override
  String vaultWasDue(String when) {
    return 'Vencía $when';
  }

  @override
  String vaultShipBy(String when) {
    return 'Enviar antes de $when';
  }

  @override
  String get vaultToShip => 'Por enviar';

  @override
  String get vaultYouSend => 'Envías tú';

  @override
  String vaultSoldOn(String where) {
    return 'vendido en $where';
  }

  @override
  String vaultPickUpBy(String when) {
    return 'Recoger antes de $when';
  }

  @override
  String get vaultReadyPickup => 'Listo para recoger';

  @override
  String vaultRenewsWhen(String when) {
    return 'Se renueva $when';
  }

  @override
  String vaultEndsWhen(String when) {
    return 'Termina $when';
  }

  @override
  String vaultPerPeriod(String money, String period) {
    String _temp0 = intl.Intl.selectLogic(period, {
      'week': '$money a la semana',
      'month': '$money al mes',
      'year': '$money al año',
      'other': '$money',
    });
    return '$_temp0';
  }

  @override
  String vaultSince(String day) {
    return 'desde $day';
  }

  @override
  String get vaultUpdatePayment => 'Actualizar pago';

  @override
  String get vaultCoach => 'Coche';

  @override
  String get vaultTicket => 'Billete';

  @override
  String vaultInHours(int hours) {
    return 'en $hours h';
  }

  @override
  String vaultInMinutes(int minutes) {
    return 'en $minutes min';
  }

  @override
  String vaultDeliveredWeek(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count paquetes entregados esta semana',
      one: '1 paquete entregado esta semana',
    );
    return '$_temp0';
  }

  @override
  String vaultSpentIn(String month) {
    return 'Gastado en $month';
  }

  @override
  String vaultReceipts(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count recibos',
      one: '1 recibo',
    );
    return '$_temp0';
  }

  @override
  String get vaultExportMonth => 'Exportar mes';

  @override
  String vaultSpentTab(String money) {
    return 'Gastado · $money';
  }

  @override
  String vaultMoneyInTab(String money) {
    return 'Ingresos · $money';
  }

  @override
  String vaultVia(String service) {
    return 'con $service';
  }

  @override
  String get vaultSpendingNote =>
      'Leído en el dispositivo desde recibos y facturas';

  @override
  String vaultExported(int count, String file) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$file y $count PDF guardados en Descargas',
      one: '$file y 1 PDF guardados en Descargas',
      zero: '$file guardado en Descargas',
    );
    return '$_temp0';
  }

  @override
  String get vaultNotExported => 'No se pudo exportar el mes';

  @override
  String get vaultPrevMonth => 'Mes anterior';

  @override
  String get vaultNextMonth => 'Mes siguiente';

  @override
  String get vaultNothingThisMonth => 'No hay recibos este mes.';

  @override
  String vaultSubscriptionsRow(int count) {
    return 'Suscripciones · $count';
  }

  @override
  String get vaultCsvHeader =>
      'Fecha,Quién,Qué,Importe,Moneda,Pagado con,Archivo,Número de IVA';

  @override
  String vaultComingUp(int count) {
    return '$count próximos';
  }

  @override
  String get vaultNoTrips => 'No hay viajes por delante';

  @override
  String get vaultPastTrips => 'Viajes pasados';

  @override
  String vaultThisYear(int count) {
    return '$count este año';
  }

  @override
  String vaultTripNowBack(String when) {
    return 'Ahora · vuelta $when';
  }

  @override
  String get vaultLegDone => 'Hecho';

  @override
  String vaultUntilTime(String time) {
    return 'Hasta las $time';
  }

  @override
  String vaultUntilDay(String day) {
    return 'Hasta el $day';
  }

  @override
  String get vaultTripsNote =>
      'Trenes, ferris, vuelos, alojamientos, aparcamientos y entradas';

  @override
  String vaultNights(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count noches',
      one: '1 noche',
    );
    return '$_temp0';
  }

  @override
  String vaultFromTime(String time) {
    return 'desde las $time';
  }

  @override
  String vaultCoachSeat(String coach, String seat) {
    return 'coche $coach, asiento $seat';
  }

  @override
  String vaultSeatIs(String seat) {
    return 'asiento $seat';
  }

  @override
  String vaultCodeIs(String code) {
    return 'código $code';
  }

  @override
  String vaultFlightLeg(String number, String from, String to) {
    return 'Vuelo $number · $from → $to';
  }

  @override
  String vaultSoldFor(String who, String money) {
    return 'Vendido en $who · $money';
  }

  @override
  String vaultSoldOnly(String who) {
    return 'Vendido en $who';
  }

  @override
  String get vaultSaleOnWay => 'En camino';

  @override
  String get vaultSaleReceived => 'Recibido';

  @override
  String get vaultPaidOut => 'Cobrado';

  @override
  String get vaultCanGoBack => 'Aún se puede devolver';

  @override
  String get vaultUnderWarranty => 'En garantía';

  @override
  String vaultDaysToReturn(String who, int days) {
    return '$who · $days días para devolver';
  }

  @override
  String vaultBought(String day) {
    return 'comprado $day';
  }

  @override
  String vaultWarrantyTo(String month) {
    return 'Garantía $month';
  }

  @override
  String get vaultCodeCopied => 'Código copiado';

  @override
  String get vaultCopyCode => 'Copiar código';

  @override
  String vaultDocKind(String kind) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'payslip': 'Nómina',
      'statement': 'Extracto',
      'tax': 'Documento fiscal',
      'contract': 'Contrato',
      'other': 'Documento',
    });
    return '$_temp0';
  }

  @override
  String get vaultOpenFile => 'Abrir archivo';

  @override
  String vaultBookingsCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count reservas',
      one: '1 reserva',
    );
    return '$_temp0';
  }

  @override
  String vaultDocumentsCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count documentos',
      one: '1 documento',
    );
    return '$_temp0';
  }

  @override
  String get vaultCategoryEmpty => 'Nada por aquí ahora mismo.';

  @override
  String get vaultFlagged => 'te necesita';

  @override
  String get suggestWroteTo => 'Escribiste a';

  @override
  String get suggestWroteToYou => 'Te escribió';

  @override
  String get readerEmptyTap => 'Toca un mensaje para leerlo.';

  @override
  String get noticeAwayTitle => 'Mientras no estabas';

  @override
  String noticeAwayEmails(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos',
      one: '1 correo',
    );
    return '$_temp0';
  }

  @override
  String noticeAwayPeople(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count de personas',
      one: '1 de una persona',
    );
    return '$_temp0';
  }

  @override
  String get quietWeekends => 'Fines de semana, todo el día';

  @override
  String get quietWeekendsHint => 'Sábado y domingo';

  @override
  String get quietWhile => 'Durante el silencio';

  @override
  String get quietWhileHint => 'Sin avisos lo resume todo al final';

  @override
  String get quietNoSound => 'Sin sonido';

  @override
  String get quietNoNotices => 'Sin avisos';

  @override
  String quietRingsAsUsual(String address) {
    return '$address · suena como siempre';
  }

  @override
  String get quietAccountsHint =>
      'Las cuentas desactivadas suenan como siempre en las horas de silencio.';

  @override
  String languageName(String code) {
    String _temp0 = intl.Intl.selectLogic(code, {
      'ar': 'árabe',
      'bg': 'búlgaro',
      'ca': 'catalán',
      'cs': 'checo',
      'zh': 'chino',
      'da': 'danés',
      'de': 'alemán',
      'el': 'griego',
      'en': 'inglés',
      'et': 'estonio',
      'fi': 'finés',
      'fr': 'francés',
      'he': 'hebreo',
      'hi': 'hindi',
      'hr': 'croata',
      'hu': 'húngaro',
      'id': 'indonesio',
      'it': 'italiano',
      'ja': 'japonés',
      'ko': 'coreano',
      'lt': 'lituano',
      'lv': 'letón',
      'nl': 'neerlandés',
      'nb': 'noruego',
      'pl': 'polaco',
      'pt': 'portugués',
      'ro': 'rumano',
      'ru': 'ruso',
      'sk': 'eslovaco',
      'sl': 'esloveno',
      'es': 'español',
      'sr': 'serbio',
      'sv': 'sueco',
      'th': 'tailandés',
      'tr': 'turco',
      'uk': 'ucraniano',
      'vi': 'vietnamita',
      'other': '$code',
    });
    return '$_temp0';
  }

  @override
  String translateWrittenIn(String language) {
    return 'Escrito en $language';
  }

  @override
  String get translateAction => 'Traducir';

  @override
  String translateGetting(String from, String to) {
    return 'Obteniendo $from–$to';
  }

  @override
  String translateGettingSize(String from, String to, String size) {
    return 'Obteniendo $from–$to · $size';
  }

  @override
  String get translating => 'Traduciendo…';

  @override
  String translatedFrom(String language) {
    return 'Traducido del $language · en este dispositivo';
  }

  @override
  String get translatedShort => 'Traducido';

  @override
  String get translateShowOriginal => 'Mostrar original';

  @override
  String get translateOriginalShort => 'Original';

  @override
  String translateNeedsDownload(String from, String to) {
    return 'Para traducir, descarga primero $from y $to.';
  }

  @override
  String get translateFailed =>
      'No se pudo traducir este correo. Inténtalo de nuevo.';

  @override
  String get appearanceTranslateInto => 'Traducir a';

  @override
  String get translateIntoApp => 'Idioma de la app';

  @override
  String get translateIntoHint =>
      'Los correos en otros idiomas ofrecen Traducir. Ocurre en este dispositivo.';

  @override
  String translatePair(String from, String to) {
    return '$from → $to';
  }

  @override
  String get translateRemove => 'Quitar';

  @override
  String get translatePairsFailed =>
      'No se pudieron leer los idiomas descargados para traducir.';

  @override
  String translateRemoveFailed(String pair) {
    return 'No se pudo eliminar $pair. Inténtalo de nuevo.';
  }

  @override
  String translateRemovePair(String pair) {
    return 'Quitar $pair';
  }

  @override
  String get printEmail => 'Imprimir…';

  @override
  String printTooltip(String keys) {
    return 'Imprimir… $keys';
  }

  @override
  String get printOrSavePdf => 'Imprimir o guardar como PDF';

  @override
  String get reportSpam => 'Marcar como spam';

  @override
  String reportedSpamMany(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count conversaciones marcadas como spam',
      one: 'Marcado como spam',
    );
    return '$_temp0';
  }

  @override
  String get notSpam => 'No es spam';

  @override
  String notSpamMany(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count conversaciones movidas a Bandeja de entrada',
      one: 'Movido a Bandeja de entrada',
    );
    return '$_temp0';
  }

  @override
  String get spamFolder => 'Spam';

  @override
  String get printDate => 'Fecha';

  @override
  String printAttachments(String files) {
    return 'Adjuntos: $files';
  }

  @override
  String get helpTitle => 'Ayuda y comentarios';

  @override
  String get helpSubtitle =>
      'Informa de un problema o sugiere una idea. Nada se envía sin ti.';

  @override
  String get reportProblem => 'Informar de un problema';

  @override
  String get reportThisProblem => 'Informar de este problema';

  @override
  String get reportCantAddAccount => 'No puedo añadir mi cuenta';

  @override
  String get suggestIdea => 'Sugerir una idea';

  @override
  String get shakeToReport => 'Agitar para informar';

  @override
  String get shakeToReportHint => 'Agita el teléfono en cualquier pantalla';

  @override
  String get yourReports => 'Tus informes';

  @override
  String get reportNone => 'Aún no hay informes.';

  @override
  String get reportTitle => 'Informe';

  @override
  String get reportKindProblem => 'Problema';

  @override
  String get reportKindIdea => 'Idea';

  @override
  String get reportTitleField => 'Título';

  @override
  String get reportTitleHint => 'En pocas palabras';

  @override
  String get reportProblemField => 'Qué ha pasado';

  @override
  String get reportIdeaField => 'Qué y por qué';

  @override
  String get reportDescriptionHint => 'Qué hiciste y qué esperabas';

  @override
  String get reportScreenshot => 'Captura de esta pantalla';

  @override
  String get reportScreenshotWindow => 'Captura de esta ventana';

  @override
  String get reportScreenshotOff => 'Desactivada: puede mostrar tu correo';

  @override
  String get reportScreenshotOn => 'Toca la imagen para ocultar partes';

  @override
  String get reportLog => 'Registro de la app';

  @override
  String get reportLogHint =>
      'Sin direcciones ni nombres. Revísalo antes de enviar';

  @override
  String get reportDevice => 'Información del dispositivo y la app';

  @override
  String get reportDeviceHint => 'Versión, modelo, idioma';

  @override
  String get reportAlways => 'Siempre';

  @override
  String get reportAttachments => 'Imágenes y vídeos';

  @override
  String reportAttachmentsHint(String image, String video) {
    return 'Imágenes hasta $image, vídeos hasta $video';
  }

  @override
  String get reportAttach => 'Adjuntar';

  @override
  String reportAttachType(String name) {
    return 'No se puede adjuntar $name: elige una imagen PNG, JPEG, WebP o GIF, o un vídeo MP4, WebM o MOV.';
  }

  @override
  String reportImageTooLarge(String name, String max) {
    return '$name es demasiado grande: las imágenes pueden ocupar hasta $max.';
  }

  @override
  String reportVideoTooLarge(String name, String max) {
    return '$name es demasiado grande: los vídeos pueden ocupar hasta $max.';
  }

  @override
  String reportAttachTooMany(int count) {
    return 'Un informe puede llevar hasta $count archivos.';
  }

  @override
  String get reportAttachFailed =>
      'No se pudieron abrir los archivos. Inténtalo de nuevo.';

  @override
  String get reportSectionAttachment => 'Adjunto';

  @override
  String get reportSeeSent => 'Ver qué se envía';

  @override
  String get reportSend => 'Enviar';

  @override
  String get reportQueued => 'Informe en cola';

  @override
  String get reportNotKept => 'No se pudo guardar el informe';

  @override
  String get reportWhatsSent => 'Qué se envía';

  @override
  String get reportSectionReport => 'Informe';

  @override
  String get reportSectionDevice => 'Dispositivo';

  @override
  String get reportSectionScreenshot => 'Captura';

  @override
  String get reportHideParts => 'Ocultar partes';

  @override
  String get reportDragToBlur => 'Arrastra para difuminar';

  @override
  String get reportDone => 'Hecho';

  @override
  String get reportStatusQueued => 'En cola';

  @override
  String get reportStatusSending => 'Enviando';

  @override
  String get reportStatusFailed => 'Fallido';

  @override
  String get reportStatusEmailed => 'Enviado por correo';

  @override
  String get reportWaitOffline => 'esperando una red';

  @override
  String get reportWaitTurn => 'sale en un momento';

  @override
  String reportWaitAt(String time) {
    return 'sale a las $time';
  }

  @override
  String get reportWaitPaused => 'sale más tarde hoy o mañana';

  @override
  String get reportTapRetry => 'toca para reintentar';

  @override
  String get reportTryAgain => 'Reintentar';

  @override
  String get reportByEmail => 'Enviar por correo en su lugar';

  @override
  String get reportDelete => 'Eliminar';

  @override
  String get reportPrivacyLine =>
      'Se convierte en una incidencia privada en GitHub para quienes mantienen la app.';

  @override
  String get reportPrivacyLink => 'Cómo se tratan los informes';

  @override
  String get reportPrivacyTitle => 'Informes y privacidad';

  @override
  String get reportPrivacyWhat =>
      'Qué se envía: solo lo que muestra «Ver qué se envía». Tus palabras, los datos del dispositivo y de la app, y la captura, el registro y los archivos que dejes activados. Del registro se quitan direcciones, nombres y asuntos, pero algo puede escaparse: revísalo antes de enviar.';

  @override
  String reportPrivacyWhere(String relay, int days) {
    String _temp0 = intl.Intl.pluralLogic(
      days,
      locale: localeName,
      other: '$days días',
      one: '1 día',
    );
    return 'Adónde va: a través del relé del proyecto en Cloudflare ($relay) a una incidencia privada en GitHub, en Estados Unidos. Los adjuntos quedan en el almacenamiento de Cloudflare en la UE y se eliminan a los $_temp0.';
  }

  @override
  String reportPrivacyWhereEmail(String contact) {
    return 'Adónde va: por correo desde tu propia cuenta a $contact.';
  }

  @override
  String reportPrivacyWho(String controller) {
    return 'Quién lo ve: $controller, las personas que ayudan a mantener Piuma Mail y las herramientas que usan para ordenar los informes, asistentes de IA incluidos. Los informes nunca se venden ni se usan para publicidad.';
  }

  @override
  String get reportPrivacyKeep =>
      'Cuánto tiempo: la incidencia se guarda mientras ayude a resolver el problema. Eliminar un informe en Tus informes solo quita la copia de este dispositivo.';

  @override
  String reportPrivacyErase(String contact) {
    return 'Para saber qué se guarda o pedir que se borre, escribe a $contact con el número del informe.';
  }

  @override
  String get reportPrivacyFull => 'Aviso de privacidad completo';

  @override
  String get reportDeleteTitle => '¿Eliminar este informe?';

  @override
  String reportDeleteSent(int number) {
    return 'Lo quita de este dispositivo. El informe enviado (#$number) sigue con quienes mantienen la app: puedes pedirles que también lo borren.';
  }

  @override
  String get reportDeleteHere => 'Eliminar de este dispositivo';

  @override
  String get reportDeleteAndErase => 'Pedir también que se borre';

  @override
  String get reportOptions => 'Opciones del informe';

  @override
  String get crashLine =>
      'Piuma tuvo un problema la última vez. ¿Enviar un informe?';

  @override
  String get crashReport => 'Informar';

  @override
  String get crashDismiss => 'Descartar';

  @override
  String reportStatusSent(int number) {
    return 'Enviado #$number';
  }

  @override
  String reportSectionLog(int lines) {
    String _temp0 = intl.Intl.pluralLogic(
      lines,
      locale: localeName,
      other: '$lines líneas',
      one: '1 línea',
    );
    return 'Registro de la app · $_temp0';
  }

  @override
  String reportShown(String title, String status) {
    return '$title, $status';
  }

  @override
  String get paletteHelp => 'Ayuda';

  @override
  String get awayTitle => 'Respuesta automática';

  @override
  String get awayNote => 'Responde por ti, incluso con la app cerrada';

  @override
  String get awayFrom => 'Desde';

  @override
  String get awayToInline => 'hasta';

  @override
  String get awayTo => 'Hasta';

  @override
  String get awaySubject => 'Asunto';

  @override
  String get awayMessage => 'Mensaje';

  @override
  String get awayEndsNote =>
      'Termina sola después del último día. Deja \"hasta\" vacío para mantenerla activa hasta que la desactives.';

  @override
  String awaySubjectUntil(String date) {
    return 'Fuera hasta el $date';
  }

  @override
  String get awaySubjectPlain => 'Fuera de la oficina';

  @override
  String awayBodyUntil(String date) {
    return 'Hola, estoy fuera hasta el $date y responderé a mi vuelta.';
  }

  @override
  String get awayBodyPlain => 'Hola, estoy fuera y responderé a mi vuelta.';

  @override
  String get awayToday => 'Hoy';

  @override
  String get awayNoEnd => 'Sin fin';

  @override
  String get awayPickFrom => 'Primer día';

  @override
  String get awayPickTo => 'Último día';

  @override
  String get awayKeepOn => 'Mantenerla activa hasta que la desactive';

  @override
  String get awayOtherFilters =>
      'No se puede activar junto a tus filtros actuales. Desactívalos primero en el servidor.';

  @override
  String get awayUnsupported =>
      'Este servidor ya no admite respuestas automáticas.';

  @override
  String get awayOffline =>
      'No se pudo contactar con el servidor. Inténtalo de nuevo en un momento.';

  @override
  String awayLineUntil(String account, String date) {
    return 'Respuesta automática activa para $account hasta el $date';
  }

  @override
  String awayLineOn(String account) {
    return 'Respuesta automática activa para $account';
  }

  @override
  String get awayTurnOff => 'Desactivar';

  @override
  String get awayRowOff => 'Desactivada';

  @override
  String get awayRowOn => 'Activada';

  @override
  String awayRowUntil(String date) {
    return 'Activada hasta el $date';
  }

  @override
  String get featuresSubtitle =>
      'Desactiva lo que no uses. Desaparece en todas partes y no se borra nada.';

  @override
  String get featuresZones => 'Zonas';

  @override
  String get featuresOnDevice => 'En este dispositivo';

  @override
  String get featuresOnDeviceNote => 'Nada de esto sale nunca del dispositivo.';

  @override
  String get featureNewslettersHint =>
      'Los boletines en su propia lista, para leerlos como una revista';

  @override
  String get featureNewslettersOff =>
      'Desactivado · los boletines llegan a la bandeja como cualquier correo';

  @override
  String get featureVaultHint =>
      'Pagos, paquetes, viajes y plazos como tarjetas';

  @override
  String get featureVaultOff =>
      'Desactivado · estos correos se quedan como están, sin tarjetas ni avisos';

  @override
  String get featureAttachmentsHint =>
      'Todos los archivos que has recibido, en un solo lugar';

  @override
  String get featureAttachmentsOff =>
      'Desactivado · los archivos se quedan en sus correos y la búsqueda los sigue encontrando';

  @override
  String get featureInShortHint =>
      'Lo esencial de las conversaciones largas, encima del primer correo';

  @override
  String get featureInShortOff =>
      'Desactivado · las conversaciones se abren sin el resumen';

  @override
  String get featureTranslate => 'Traducir';

  @override
  String get featureTranslateHint =>
      'Ofrece traducir los correos escritos en otros idiomas';

  @override
  String get featureTranslateOff =>
      'Desactivado · no se ofrece traducir y no se descarga ningún idioma';

  @override
  String get featureFoundDates => 'Fechas en los correos';

  @override
  String get featureFoundDatesHint =>
      'Añadir al calendario fechas y horas encontradas en el texto';

  @override
  String get featureFoundDatesOff =>
      'Desactivado · las invitaciones siguen mostrando su tarjeta';

  @override
  String get nextEmail => 'Correo siguiente';

  @override
  String get previousEmail => 'Correo anterior';

  @override
  String get appearanceLanguage => 'Idioma';

  @override
  String get languageDevice => 'Idioma del dispositivo';

  @override
  String senderLooksLike(String domain, String like) {
    return '$domain parece $like, pero es otra dirección.';
  }

  @override
  String senderBrand(String brand, String domain) {
    return 'El nombre dice $brand, pero la dirección es de $domain.';
  }

  @override
  String senderDmarcFailed(String domain) {
    return 'Este correo dice venir de $domain, pero $domain no lo envió.';
  }

  @override
  String get senderDetails => 'Detalles';

  @override
  String get senderDetailsTitle => 'Qué se comprobó';

  @override
  String get senderSentBy => 'Enviado por';

  @override
  String get senderNotKnown => 'Desconocido';

  @override
  String get senderSignature => 'Firma';

  @override
  String get senderSignatureNone => 'Ninguna';

  @override
  String get senderDomainCheck => 'Comprobación del dominio';

  @override
  String get senderDomainCheckFailed => 'No superada (DMARC)';

  @override
  String get senderLooksLikeLabel => 'Parece';

  @override
  String senderLooksLikeValue(String like, int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos de allí',
      one: '1 correo de allí',
      zero: 'ningún correo de allí',
    );
    return '$like, $_temp0';
  }

  @override
  String get senderNameSays => 'El nombre dice';

  @override
  String get senderDetailsNote =>
      'Calculado en este dispositivo a partir de lo que escribió tu servidor de correo. Los enlaces de este correo preguntan antes de abrirse.';

  @override
  String impostorLinkBody(String real) {
    return 'Puede que este correo no sea de quien dice. El enlace lleva a $real.';
  }

  @override
  String unreadableLinkBody(String real) {
    return 'No se puede saber con certeza adónde lleva este enlace: $real.';
  }

  @override
  String get updates => 'Actualizaciones';

  @override
  String get updatesVersion => 'Versión';

  @override
  String get upToDate => 'Al día';

  @override
  String get updatesAuto => 'Piuma busca nuevas versiones por sí sola';

  @override
  String get checkForUpdates => 'Buscar actualizaciones';

  @override
  String get updateChecking => 'Comprobando…';

  @override
  String get checkedJustNow => 'Comprobado ahora';

  @override
  String checkedMinutesAgo(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Comprobado hace $count minutos',
      one: 'Comprobado hace 1 minuto',
    );
    return '$_temp0';
  }

  @override
  String checkedHoursAgo(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Comprobado hace $count horas',
      one: 'Comprobado hace 1 hora',
    );
    return '$_temp0';
  }

  @override
  String checkedDaysAgo(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Comprobado hace $count días',
      one: 'Comprobado ayer',
    );
    return '$_temp0';
  }

  @override
  String updateDownloading(String version, int percent) {
    return 'Descargando $version · $percent%';
  }

  @override
  String updateDownloadedOf(String done, String total) {
    return '$done de $total';
  }

  @override
  String updateReadyTitle(String version) {
    return 'Lista · $version';
  }

  @override
  String get updateGoesInOnRestart => 'Se instala cuando Piuma se reinicia';

  @override
  String get restart => 'Reiniciar';

  @override
  String get updateCouldntCheck => 'No se pudo comprobar';

  @override
  String get tryAgain => 'Reintentar';

  @override
  String get seeWhatsNew => 'Ver novedades';

  @override
  String get whatsNew => 'Novedades';

  @override
  String whatsNewVersion(String version) {
    return 'Piuma Mail $version';
  }

  @override
  String get updateKeepsMail =>
      'El correo y los borradores se conservan. Piuma se cierra y se vuelve a abrir en unos segundos.';

  @override
  String get restartNow => 'Reiniciar ahora';

  @override
  String updateReadyLine(String version) {
    return 'Actualización lista · $version';
  }

  @override
  String updatedTo(String version) {
    return 'Actualizado a $version';
  }

  @override
  String updateAvailableTitle(String version) {
    return 'Disponible · $version';
  }

  @override
  String get updateAvailableHint => 'Descárgala desde la página de la versión';

  @override
  String get updateDownload => 'Descargar';

  @override
  String updateAvailableLine(String version) {
    return 'Nueva versión · $version';
  }

  @override
  String get updatesAutomatic => 'Buscar nuevas versiones';

  @override
  String get updatesAutomaticHint => 'Pregunta a GitHub cada pocas horas';

  @override
  String get updatesOnlyWhenAsked => 'Piuma solo busca cuando se lo pides';

  @override
  String get updatesEarly => 'Versiones anticipadas';

  @override
  String get updatesEarlyHint =>
      'Las nuevas versiones unos días antes, con más errores';

  @override
  String get swipeHintArchiveSnooze =>
      'Desliza a la derecha para archivar, a la izquierda para posponer';

  @override
  String get swipeHintArchive => 'Desliza a la derecha para archivar';

  @override
  String get formatting => 'Formato';

  @override
  String get formatBold => 'Negrita';

  @override
  String get formatItalic => 'Cursiva';

  @override
  String get formatLink => 'Enlace';

  @override
  String get formatBullets => 'Lista con viñetas';

  @override
  String get formatNumbers => 'Lista numerada';

  @override
  String get formatQuote => 'Cita';

  @override
  String get linkAddressHint => 'Pega o escribe una dirección';

  @override
  String get linkAdd => 'Añadir';

  @override
  String get linkRemove => 'Quitar enlace';

  @override
  String imagesOffBar(int count, String sender) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          '$count imágenes están desactivadas, así $sender no sabe cuándo lo abres.',
      one: '1 imagen está desactivada, así $sender no sabe cuándo lo abres.',
    );
    return '$_temp0';
  }

  @override
  String get loadImages => 'Cargar imágenes';

  @override
  String get alwaysForSender => 'Siempre de este remitente';

  @override
  String get cleanView => 'Vista limpia';

  @override
  String get viewOriginal => 'Original';

  @override
  String get viewClean => 'Limpia';

  @override
  String get calGoogle => 'Google Calendar';

  @override
  String get calGoogleSub => 'Lee eventos y disponibilidad con un enlace iCal';

  @override
  String get calGoogleLabel => 'Dirección iCal de Google Calendar';

  @override
  String get calGoogleHint =>
      'En Google Calendar desde un ordenador: Configuración › tu calendario › Integrar el calendario › Dirección secreta en formato iCal. Solo lectura; conexión directa.';

  @override
  String get bundledReleaseNotes =>
      '## El correo, hecho ligero\n- Diseños originales con desplazamiento único y control de imágenes\n- Barra de formato y acceso al editor completo en las respuestas\n- Gestos de deslizamiento horizontal más precisos\n- Avisos de remitente para marcas suplantadas y dominios similares\n- Exportación CSV mensual de la Bóveda con NIF/IVA del comercio';

  @override
  String syncHeldTitle(String email) {
    return '$email se quitó en otro dispositivo';
  }

  @override
  String syncHeldWaiting(String what) {
    return 'Aquí todavía tiene $what. ¿Lo quitas también de este dispositivo o lo mantienes en todos?';
  }

  @override
  String syncHeldOutbox(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos pendientes de enviar',
      one: '1 correo pendiente de enviar',
    );
    return '$_temp0';
  }

  @override
  String syncHeldDrafts(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count borradores aún no guardados en el servidor',
      one: '1 borrador aún no guardado en el servidor',
    );
    return '$_temp0';
  }

  @override
  String syncHeldPending(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count cambios que aún no están en el servidor',
      one: '1 cambio que aún no está en el servidor',
    );
    return '$_temp0';
  }

  @override
  String get syncHeldHome =>
      'Su buzón guarda tu espacio de sincronización, así que se queda aquí. Mantenlo o mueve antes el espacio a otro buzón.';

  @override
  String get syncHeldRemove => 'Quitar aquí';

  @override
  String get syncHeldKeep => 'Mantenerlo';

  @override
  String get syncRollbackTitle =>
      'Se descartó una copia más antigua de tu espacio';

  @override
  String syncRollbackBody(String email) {
    return 'Puede haberla vuelto a poner alguien con acceso a $email o un dispositivo que desvinculaste. No se tomó nada de ella. Si vuelve a pasar, cambia la contraseña de ese buzón.';
  }

  @override
  String get syncOutdatedTitle =>
      'Actualiza Piuma para sincronizar los cambios de este dispositivo';

  @override
  String get syncOutdatedBody =>
      'Otro dispositivo guardó tu espacio con una versión más reciente. Este sigue recibiendo cambios y guarda los suyos hasta que se actualice.';

  @override
  String get syncExposedTitle => 'Cambia estas contraseñas';

  @override
  String syncExposedBody(String name) {
    return '$name ya no puede leer tu espacio, pero aún conoce las contraseñas de estos buzones. Cámbialas con tu proveedor para dejarlo también fuera de tu correo.';
  }

  @override
  String get syncExposedDone => 'Entendido';

  @override
  String get syncPaused => 'En pausa en este dispositivo';

  @override
  String get syncConfirmTitle => 'Confirma este dispositivo';

  @override
  String get syncConfirmBody =>
      'Piuma ahora comprueba qué dispositivos forman parte de tu espacio. Hasta que confirmes este con tu frase de recuperación, o con un código de un dispositivo ya actualizado, aquí no se sincroniza nada.';

  @override
  String get syncConfirm => 'Confirmar';

  @override
  String get syncConflictTitle => 'Dos dispositivos se quitaron entre sí';

  @override
  String syncConflictBody(String names) {
    return '$names se quitaron el uno al otro de tu espacio, y puede que uno ya no sea tuyo. La sincronización se detuvo en este dispositivo: vuelve a vincularlo desde un dispositivo que aún tengas.';
  }

  @override
  String get syncLinkAgain => 'Vincular de nuevo';

  @override
  String syncUnlinkedTitle(String name) {
    return '$name quitó este dispositivo';
  }

  @override
  String get syncUnlinkedBody =>
      'La sincronización se detuvo en este dispositivo; sus cuentas y su correo se quedan aquí. Si no fuiste tú, vuelve a vincularlo desde un dispositivo que aún tengas. Si no, desactiva la sincronización aquí.';

  @override
  String get syncExposedNowTitle => 'Cambia estas contraseñas ya';

  @override
  String syncExposedNowBody(String name, String email) {
    return '$name aún conoce estas contraseñas. Empieza por $email: hasta que cambie su contraseña, $name todavía puede llegar a la carpeta que guarda tu espacio.';
  }

  @override
  String get syncExposedChanged => 'Ya las cambié';

  @override
  String get syncExposedFirst => 'Primero: guarda tu espacio';

  @override
  String get syncFailRollback =>
      'En este buzón solo hay una copia más antigua de tu espacio. No se cambió nada.';

  @override
  String get syncFailOutdated =>
      'Tu espacio se guardó con una versión más reciente de Piuma. Actualiza Piuma en este dispositivo.';

  @override
  String pairServer(String host) {
    return 'Inicia sesión en $host';
  }

  @override
  String get pairServerFromCode =>
      'Este servidor viene del código, no de la configuración de tu proveedor. Comprueba que es de tu proveedor antes de escribir la contraseña.';

  @override
  String get pairServerChecking => 'Comprobando el servidor…';

  @override
  String pairRefusedDevice(String kind) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'phone': 'Tu teléfono dijo que no eras tú.',
      'tablet': 'Tu tableta dijo que no eras tú.',
      'other': 'Tu ordenador dijo que no eras tú.',
    });
    return '$_temp0';
  }

  @override
  String pairCodeBodyDevice(String kind) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'phone': 'Abre Ajustes › Dispositivos y sincronización en tu teléfono e introduce el código.',
      'tablet': 'Abre Ajustes › Dispositivos y sincronización en tu tableta e introduce el código.',
      'other': 'Abre Ajustes › Dispositivos y sincronización en tu ordenador e introduce el código.',
    });
    return '$_temp0';
  }

  @override
  String pairWaitingDevice(String kind) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'phone': 'Esperando a que tu teléfono confirme…',
      'tablet': 'Esperando a que tu tableta confirme…',
      'other': 'Esperando a que tu ordenador confirme…',
    });
    return '$_temp0';
  }

  @override
  String pairStep1Device(String kind, String title) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'phone': 'Tu teléfono mostrará “$title”',
      'tablet': 'Tu tableta mostrará “$title”',
      'other': 'Tu ordenador mostrará “$title”',
    });
    return '$_temp0';
  }

  @override
  String pairConfirmFromDevice(String kind, String ago) {
    String _temp0 = intl.Intl.selectLogic(kind, {
      'phone':
          'Por seguridad, confirma desde un dispositivo ya vinculado: tu teléfono, activo $ago.',
      'tablet':
          'Por seguridad, confirma desde un dispositivo ya vinculado: tu tableta, activa $ago.',
      'other':
          'Por seguridad, confirma desde un dispositivo ya vinculado: tu ordenador, activo $ago.',
    });
    return '$_temp0';
  }

  @override
  String get syncRecoveryChangedTitle =>
      'Apunta tu nueva frase de recuperación';

  @override
  String get syncRecoveryChangedBody =>
      'Tu espacio tiene una clave y una frase de recuperación nuevas, porque un dispositivo salió o se desvincularon dos a la vez. La que apuntaste ya no sirve.';

  @override
  String get saveSearch => 'Guardar búsqueda';

  @override
  String get savedSearchEdit => 'Editar búsqueda guardada';

  @override
  String get savedSearchName => 'Nombre';

  @override
  String get savedSearchSave => 'Guardar';

  @override
  String get savedSearchDelete => 'Eliminar búsqueda';

  @override
  String get savedSearchDeleteNote =>
      'Solo se elimina la búsqueda guardada: los correos se quedan donde están.';

  @override
  String get savedSearchNameTaken =>
      'Otra búsqueda guardada ya tiene este nombre.';

  @override
  String get savedSearchesSection => 'BÚSQUEDAS GUARDADAS';

  @override
  String get savedSearches => 'Búsquedas guardadas';

  @override
  String get searchSuggestions => 'Sugerencias';

  @override
  String get searchOnServer => 'Buscar en el servidor';

  @override
  String get searchOnServerHeading => 'En el servidor';

  @override
  String get searchingServers => 'Buscando en el servidor…';

  @override
  String get searchServerError => 'No se ha podido buscar en el servidor.';

  @override
  String get searchServerLocalOnly =>
      'Esta búsqueda solo puede mirar en este dispositivo.';

  @override
  String get searchServerNothing => 'No hay nada más en el servidor.';

  @override
  String get searchFromServer => 'Encontrado en el servidor';

  @override
  String get searchServerPartial =>
      'Algunas carpetas no se han podido buscar por completo.';

  @override
  String get searchServerMaybe =>
      'Los correos más antiguos, y el texto que este dispositivo no ha guardado, pueden seguir en el servidor.';

  @override
  String searchServerTextRefused(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          'Los servidores de $count cuentas solo buscan letras simples (A–Z), así que no se les preguntó por este texto.',
      one: 'El servidor de 1 cuenta solo busca letras simples (A–Z), así que no se le preguntó por este texto.',
    );
    return '$_temp0';
  }

  @override
  String searchServerPartialIn(String accounts) {
    return 'Buscado solo en parte: $accounts. Aquí está lo que se encontró antes de parar.';
  }

  @override
  String searchServerFound(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          '$count correos más encontrados en el servidor, ahora en este dispositivo.',
      one: '1 correo más encontrado en el servidor, ahora en este dispositivo.',
    );
    return '$_temp0';
  }

  @override
  String searchServerUnreachable(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'No se ha podido contactar con los servidores de $count cuentas.',
      one: 'No se ha podido contactar con el servidor de 1 cuenta.',
    );
    return '$_temp0';
  }

  @override
  String savedSearchEditNamed(String name) {
    return 'Cambiar el nombre o eliminar $name';
  }

  @override
  String get errorNoKeyring =>
      'Piuma guarda las contraseñas en el llavero del sistema y no hay ninguno en marcha. Instala e inicia uno, como GNOME Keyring o KWallet, y vuelve a intentarlo. Las contraseñas nunca se guardan en un archivo sin cifrar.';

  @override
  String get errorCertificate =>
      'No se puede confiar en el certificado del servidor.';

  @override
  String get errorSignInUnavailable =>
      'Esta copia de Piuma Mail no puede iniciar sesión en este proveedor. Escribe tu propio ID de cliente en Avanzado o usa una contraseña de aplicación si el proveedor lo permite.';

  @override
  String get errorSignInCancelled =>
      'La página de inicio de sesión se cerró antes de terminar. Vuelve a intentarlo.';

  @override
  String get errorSignInDenied =>
      'El proveedor no permitió el inicio de sesión. Vuelve a intentarlo o revisa el ID de cliente en Avanzado.';

  @override
  String get errorOAuthServers =>
      'Esta cuenta inicia sesión con la página de su proveedor, así que se queda con los servidores del proveedor, con una conexión segura.';

  @override
  String get errorPort => 'Un puerto es un número del 1 al 65535.';

  @override
  String get certUntrusted =>
      'Ninguna autoridad en la que confíe tu sistema respalda este certificado. Así se ven los servidores que crean su propio certificado.';

  @override
  String get certExpired =>
      'Este certificado ha caducado o todavía no es válido.';

  @override
  String get certNameMismatch =>
      'Este certificado se hizo para otro nombre de servidor.';

  @override
  String get certChanged =>
      'No es el certificado en el que confiabas para este servidor. Puede que se haya renovado, o que alguien esté escuchando en medio. Confía en él solo si sabes por qué cambió.';

  @override
  String get certInvalid =>
      'Este certificado no es válido y confiar en él no haría segura la conexión.';

  @override
  String get certProvider =>
      'Este es el servidor de un gran proveedor, y una autoridad siempre respalda sus certificados. Puede que alguien se interponga en la conexión: prueba otra red y revisa la fecha y la hora de este dispositivo.';

  @override
  String get certIssuedTo => 'Emitido para';

  @override
  String get certIssuedBy => 'Emitido por';

  @override
  String get certValidUntil => 'Válido hasta';

  @override
  String get certFingerprint => 'Huella SHA-256';

  @override
  String get certTrust => 'Confiar en este certificado';

  @override
  String get certTrustNew => 'Confiar en el nuevo certificado';

  @override
  String get certCopyFingerprint => 'Copiar huella';

  @override
  String get certTrustHint =>
      'Solo para esta cuenta y este certificado exacto. Antes compara la huella con la que te da tu proveedor o administrador.';

  @override
  String oauthSignInWith(String provider) {
    return 'Iniciar sesión con $provider';
  }

  @override
  String oauthLead(String provider) {
    return 'Piuma Mail abre la página de $provider en tu navegador. Inicia sesión allí y vuelve aquí: tu contraseña se queda en $provider.';
  }

  @override
  String get oauthWaiting => 'Esperando al navegador…';

  @override
  String get oauthMicrosoftNoClient =>
      'Microsoft ya no acepta tu contraseña habitual desde apps de correo. Si tu cuenta tiene una contraseña de aplicación, o tu organización todavía permite contraseñas para IMAP, úsala con la configuración del servidor. Si tienes tu propio registro de la app, escribe su ID de cliente en Avanzado.';

  @override
  String oauthNotYet(String provider) {
    return 'El inicio de sesión con $provider aún no está disponible en esta versión de Piuma Mail.';
  }

  @override
  String get contactsIntroTitle => 'Caras conocidas';

  @override
  String get contactsIntroBody =>
      'Piuma puede mostrar las fotos de tus contactos junto a su correo. Se quedan en este dispositivo: nada se copia ni se envía. Después el sistema te pedirá que permitas a Piuma leer tus contactos.';

  @override
  String get contactPhotosSetting => 'Fotos de tus contactos';

  @override
  String get contactPhotosSettingHint =>
      'Se leen solo en este dispositivo, para mostrar una cara junto a su correo. Se desactiva en los ajustes del sistema.';

  @override
  String get oauthUseAppPassword => 'Usar una contraseña de aplicación';

  @override
  String get oauthAdvanced => 'Avanzado: tu propio ID de cliente';

  @override
  String oauthAdvancedHint(String provider) {
    return 'Para tu propio registro de app en $provider. Déjalo vacío para usar el de esta versión.';
  }

  @override
  String get oauthClientId => 'ID de cliente';

  @override
  String get oauthTenant => 'Inquilino (opcional)';

  @override
  String get oauthClientSecret =>
      'Secreto de cliente (solo apps de escritorio de Google)';

  @override
  String get listFailed => 'No se pudieron mostrar estos correos.';

  @override
  String get folderRefreshFailed =>
      'No se pudo actualizar esta carpeta desde el servidor.';

  @override
  String changesDropped(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          'El servidor no aceptó $count cambios que hiciste: esos correos vuelven a estar como antes.',
      one: 'El servidor no aceptó un cambio que hiciste: ese correo vuelve a estar como antes.',
    );
    return '$_temp0';
  }

  @override
  String get composeOptions => 'Opciones';

  @override
  String get composePlainText => 'Texto sin formato';

  @override
  String get composeHighPriority => 'Prioridad alta';

  @override
  String get composeReadReceipt => 'Pedir confirmación de lectura';

  @override
  String get composePlainTitle => '¿Cambiar a texto sin formato?';

  @override
  String get composePlainBody =>
      'El texto sin formato no tiene negrita, cursiva, enlaces ni imágenes. Los enlaces conservan su dirección entre paréntesis y las imágenes se adjuntan como archivos.';

  @override
  String get composePlainConfirm => 'Cambiar a texto sin formato';

  @override
  String get sendForgotAttachmentTitle => '¿Olvidaste el adjunto?';

  @override
  String get sendForgotAttachmentBody =>
      'Tu mensaje menciona un adjunto, pero no hay nada adjunto.';

  @override
  String get sendNoSubjectTitle => '¿Enviar sin asunto?';

  @override
  String get sendNoSubjectBody =>
      'Un asunto ayuda a encontrar tu mensaje más tarde.';

  @override
  String get sendAddSubject => 'Añadir un asunto';

  @override
  String get sendAnyway => 'Enviar de todos modos';

  @override
  String fileTooLarge(String name, String size) {
    return '$name es demasiado grande: los adjuntos pueden sumar como máximo $size.';
  }

  @override
  String imageTooBig(String name) {
    return '$name es demasiado grande para ir en el texto.';
  }

  @override
  String get pastedImage => 'La imagen pegada';

  @override
  String contactGroupCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count direcciones',
      one: '1 dirección',
      zero: 'Ninguna dirección',
    );
    return '$_temp0';
  }

  @override
  String get contactGroupTag => 'Grupo';

  @override
  String readReceiptAsk(String sender) {
    return '$sender pidió que se le avise cuando leas este mensaje.';
  }

  @override
  String get readReceiptSend => 'Enviar confirmación';

  @override
  String get readReceiptDontSend => 'No enviar';

  @override
  String get readReceiptNever => 'Nunca para este remitente';

  @override
  String get readReceiptSent => 'Confirmación enviada';

  @override
  String get readReceiptFailed =>
      'No se pudo enviar la confirmación. Inténtalo más tarde.';

  @override
  String get highPriority => 'Prioridad alta';

  @override
  String get repliesTitle => 'Respuestas';

  @override
  String get replyBelowQuote => 'Responder debajo de la cita';

  @override
  String get replyBelowQuoteHint =>
      'Desactivado, las respuestas empiezan encima del mensaje citado.';

  @override
  String get quoteSelection => 'Citar solo las palabras seleccionadas';

  @override
  String get quoteSelectionHint =>
      'Con palabras seleccionadas en un mensaje, Responder cita solo esas.';

  @override
  String get plainTextTitle => 'Mensajes nuevos en texto sin formato';

  @override
  String plainTextOn(String email) {
    return '$email · los mensajes nuevos empiezan en texto sin formato';
  }

  @override
  String get contactGroupsTitle => 'Grupos de contactos';

  @override
  String get contactGroupsHint =>
      'Escribe el nombre de un grupo en Para, Cc o Cco para añadir a todos.';

  @override
  String get contactGroupNew => 'Nuevo grupo';

  @override
  String get contactGroupUntitled => 'Grupo sin nombre';

  @override
  String get contactGroupName => 'Nombre del grupo';

  @override
  String get contactGroupAddresses => 'Direcciones';

  @override
  String get contactGroupAddressesHint =>
      'Una por línea, o separadas por comas.';

  @override
  String contactGroupDelete(String name) {
    return 'Eliminar $name';
  }

  @override
  String get composeInsertPicture => 'Insertar imagen';

  @override
  String get composePastePicture => 'Pegar imagen';

  @override
  String get noPictureToPaste => 'No hay ninguna imagen en el portapapeles.';

  @override
  String get composeReadReceiptAsked => 'Confirmación de lectura pedida';

  @override
  String get readReceiptQueued =>
      'La confirmación espera en la Bandeja de salida y se enviará en cuanto se pueda.';

  @override
  String oauthOwnClientNotHere(String provider) {
    return 'En Android esta app solo puede iniciar sesión en $provider con el cliente con el que se compiló. Usa una contraseña de aplicación o una versión hecha con tu cliente.';
  }

  @override
  String get actionReplyAll => 'Responder a todos';

  @override
  String get actionReplyList => 'Responder a la lista';

  @override
  String get actionForwardAttachment => 'Reenviar como adjunto';

  @override
  String get actionRedirect => 'Redirigir';

  @override
  String get actionEditAsNew => 'Editar como nuevo';

  @override
  String get actionViewSource => 'Ver código fuente';

  @override
  String get actionSaveEml => 'Guardar como .eml';

  @override
  String get muteConversation => 'Silenciar conversación';

  @override
  String get unmuteConversation => 'Reactivar conversación';

  @override
  String get conversationMuted =>
      'Conversación silenciada: los mensajes nuevos llegan leídos y sin notificación';

  @override
  String get conversationUnmuted => 'Conversación reactivada';

  @override
  String get conversationMutedLine => 'Silenciada';

  @override
  String forwardFilesTitle(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count archivos',
      one: 'el archivo',
    );
    return 'Descargando $_temp0';
  }

  @override
  String forwardFilesDone(int done, int total) {
    return '$done de $total';
  }

  @override
  String forwardFilesFailed(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'No se pudieron adjuntar estos archivos:',
      one: 'No se pudo adjuntar este archivo:',
    );
    return '$_temp0';
  }

  @override
  String forwardWithoutFiles(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Seguir sin ellos',
      one: 'Seguir sin él',
    );
    return '$_temp0';
  }

  @override
  String get gettingEmail => 'Descargando el correo';

  @override
  String get messageFetchFailed =>
      'No se pudo obtener el correo del servidor. Comprueba la conexión e inténtalo de nuevo.';

  @override
  String get redirectTitle => 'Redirigir este correo';

  @override
  String redirectBody(String sender) {
    return 'Se envía sin cambios, tal como llegó de $sender: las respuestas van a $sender, no a ti.';
  }

  @override
  String get redirectTo => 'Para';

  @override
  String get redirectHint => 'Direcciones, separadas por comas';

  @override
  String redirectDone(String to) {
    return 'Redirigido a $to';
  }

  @override
  String get redirectFailed =>
      'No se pudo redirigir el correo. Comprueba las direcciones y la conexión.';

  @override
  String get sourceTitle => 'Código fuente del correo';

  @override
  String get sourceHeaders => 'Encabezados';

  @override
  String get sourceRaw => 'Original';

  @override
  String get sourceCopy => 'Copiar';

  @override
  String emlSaved(String name) {
    return 'Guardado como $name';
  }

  @override
  String get emlNotSaved => 'No se pudo guardar el correo';

  @override
  String recipientsMore(String names, int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count más',
      one: '1 persona más',
    );
    return '$names y $_temp0';
  }

  @override
  String get recipientYou => 'ti';

  @override
  String get recipientsBcc => 'estabas en Cco';

  @override
  String get recipientsTo => 'Para';

  @override
  String get recipientsCc => 'Cc';

  @override
  String get recipientsBccLabel => 'Cco';

  @override
  String get showRecipients => 'Mostrar quién lo recibió';

  @override
  String get hideRecipients => 'Ocultar quién lo recibió';

  @override
  String replyAllNames(String name, int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count más',
      one: '1 persona más',
    );
    return '$name y $_temp0';
  }

  @override
  String replyAllOthers(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'y $count más',
      one: 'y 1 persona más',
    );
    return '$_temp0';
  }

  @override
  String get shortcutNextEmail => 'Correo siguiente';

  @override
  String get shortcutPreviousEmail => 'Correo anterior';

  @override
  String get zoomIn => 'Ampliar';

  @override
  String get zoomOut => 'Reducir';

  @override
  String get zoomReset => 'Tamaño real';

  @override
  String zoomLevel(int percent) {
    return 'Tamaño del texto $percent %';
  }

  @override
  String get textSize => 'Tamaño del texto';

  @override
  String sourceCut(int size) {
    return 'Se muestran los primeros $size KB. Guarda como .eml para el correo completo.';
  }

  @override
  String get deviceHeading => 'Este dispositivo';

  @override
  String get deviceLead =>
      'Cómo convive Piuma con el resto de este dispositivo.';

  @override
  String get settingNotSaved =>
      'El cambio no se guardó y todo ha vuelto a como estaba. Inténtalo de nuevo.';

  @override
  String get defaultMailTitle => 'Haz de Piuma tu app de correo predeterminada';

  @override
  String get defaultMailHint =>
      'Las direcciones de correo en las que haces clic en otras apps y en sitios web abren un mensaje nuevo aquí.';

  @override
  String get defaultMailIsTitle => 'Piuma es tu app de correo predeterminada';

  @override
  String get defaultMailIs =>
      'Las direcciones de correo en las que haces clic en otras apps y en sitios web se abren aquí.';

  @override
  String get defaultMailButton => 'Hacer predeterminada';

  @override
  String get defaultMailOtherAndroid =>
      'Ahora otra app abre las direcciones de correo. Borra sus valores predeterminados en su Información de la app; la próxima vez que Android pregunte, elige Piuma y Siempre.';

  @override
  String get defaultMailAskAndroid =>
      'Android pregunta qué app usar cuando tocas una dirección de correo: elige Piuma y luego Siempre.';

  @override
  String get defaultMailAppInfo => 'Abrir información';

  @override
  String get keepRunningTitle => 'Seguir en segundo plano al cerrar';

  @override
  String get keepRunningHint =>
      'El correo nuevo te sigue avisando. Piuma se queda en la bandeja del sistema; ciérralo desde allí.';

  @override
  String get startAtLoginTitle => 'Iniciar al iniciar sesión';

  @override
  String get startAtLoginHint =>
      'Piuma se inicia en la bandeja del sistema, listo para el correo nuevo.';

  @override
  String get trayOpen => 'Abrir Piuma Mail';

  @override
  String get trayQuit => 'Salir de Piuma Mail';

  @override
  String trayTooltip(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Piuma Mail: $count sin leer',
      one: 'Piuma Mail: 1 sin leer',
      zero: 'Piuma Mail',
    );
    return '$_temp0';
  }

  @override
  String get arrivalWhichAccount => '¿Desde qué cuenta escribir?';

  @override
  String get arrivalWaits => 'El mensaje nuevo se abre cuando cierres este.';

  @override
  String arrivalFilesLeft(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count archivos eran demasiado grandes para adjuntarlos.',
      one: '1 archivo era demasiado grande para adjuntarlo.',
    );
    return '$_temp0';
  }

  @override
  String get emlFromFile => 'Abierto desde un archivo';

  @override
  String get emlImport => 'Importar a una carpeta';

  @override
  String get emlImportWhichAccount => '¿En qué cuenta importarlo?';

  @override
  String emlImportIn(String account) {
    return 'Importar a una carpeta de $account';
  }

  @override
  String emlImported(String folder) {
    return 'Importado a $folder';
  }

  @override
  String get emlNotImported =>
      'No se pudo importar. Comprueba la conexión e inténtalo de nuevo.';

  @override
  String get emlNotMail => 'Este archivo no es un correo que Piuma pueda leer.';

  @override
  String get emlTooLarge =>
      'Este archivo de correo es demasiado grande para abrirlo.';

  @override
  String get arrivalNetworkFile =>
      'Los archivos de carpetas de red no se abren en Piuma. Cópialos antes en este dispositivo.';

  @override
  String imagesOffFile(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          '$count imágenes están desactivadas, así nadie sabe cuándo abres este archivo.',
      one: '1 imagen está desactivada, así nadie sabe cuándo abres este archivo.',
    );
    return '$_temp0';
  }

  @override
  String get newMailClosedLead => 'Con Piuma cerrado';

  @override
  String get star => 'Destacar';

  @override
  String get unstar => 'Quitar destacado';

  @override
  String get folderStarred => 'Destacados';

  @override
  String get messageStarred => 'Destacado';

  @override
  String starredMany(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count conversaciones destacadas',
      one: 'Destacado',
    );
    return '$_temp0';
  }

  @override
  String unstarredMany(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Destacado quitado de $count conversaciones',
      one: 'Destacado quitado',
    );
    return '$_temp0';
  }

  @override
  String get starFailed =>
      'No se pudo cambiar el destacado. Vuelve a intentarlo en un momento.';

  @override
  String get trashFolder => 'Papelera';

  @override
  String get deleteForever => 'Eliminar para siempre';

  @override
  String deleteForeverTitle(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '¿Eliminar $count correos para siempre?',
      one: '¿Eliminar este correo para siempre?',
    );
    return '$_temp0';
  }

  @override
  String get deleteForeverNote =>
      'No se podrán recuperar, ni aquí ni en el servidor.';

  @override
  String deletedForeverMany(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos eliminados para siempre',
      one: 'Eliminado para siempre',
    );
    return '$_temp0';
  }

  @override
  String get emptyTrash => 'Vaciar papelera';

  @override
  String get emptySpam => 'Vaciar spam';

  @override
  String emptyTitle(int count, String folder) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '¿Eliminar para siempre los $count correos de $folder?',
      one: '¿Eliminar para siempre el correo de $folder?',
      zero: '$folder está vacío',
    );
    return '$_temp0';
  }

  @override
  String get emptyConfirm => 'Vaciar';

  @override
  String get emptyFailed =>
      'No se pudo vaciar. Vuelve a intentarlo cuando tengas conexión.';

  @override
  String get copyTo => 'Copiar a…';

  @override
  String copyToIn(String name) {
    return 'Copiar a una carpeta de $name';
  }

  @override
  String copiedMany(int count, String folder) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count conversaciones copiadas a $folder',
      one: 'Copiado a $folder',
    );
    return '$_temp0';
  }

  @override
  String folderActions(String name) {
    return 'Más para «$name»';
  }

  @override
  String get folderRename => 'Cambiar nombre';

  @override
  String folderRenameTitle(String name) {
    return 'Cambiar el nombre de «$name»';
  }

  @override
  String get folderNewName => 'Nombre nuevo';

  @override
  String get folderHide => 'Ocultar de las listas';

  @override
  String get folderShow => 'Mostrar en las listas';

  @override
  String get folderHidden => 'Oculta';

  @override
  String get folderDelete => 'Eliminar carpeta';

  @override
  String folderDeleteTitle(String name) {
    return '¿Eliminar «$name»?';
  }

  @override
  String folderDeleteEmails(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Sus $count correos van a la papelera.',
      one: 'Su correo va a la papelera.',
      zero: 'No contiene correos.',
    );
    return '$_temp0';
  }

  @override
  String folderDeleteSubfolders(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Sus $count subcarpetas se eliminan con ella.',
      one: 'Su subcarpeta se elimina con ella.',
    );
    return '$_temp0';
  }

  @override
  String get folderDeleteEnd =>
      'La carpeta no se podrá recuperar; sus correos sí, desde la papelera.';

  @override
  String get folderChangeFailed => 'No se pudo cambiar la carpeta.';

  @override
  String hiddenFoldersShow(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Mostrar $count carpetas ocultas',
      one: 'Mostrar 1 carpeta oculta',
    );
    return '$_temp0';
  }

  @override
  String get hiddenFoldersHide => 'Ocultar las carpetas ocultas';

  @override
  String folderExpand(String name) {
    return 'Mostrar las carpetas de $name';
  }

  @override
  String folderCollapse(String name) {
    return 'Ocultar las carpetas de $name';
  }

  @override
  String get specialFolders => 'Carpetas especiales';

  @override
  String get specialFoldersNote =>
      'Piuma las encuentra por las marcas de tu servidor y sus nombres. Si alguna es incorrecta, elige la carpeta correcta.';

  @override
  String specialFoldersOf(String name) {
    return 'Carpetas especiales de $name';
  }

  @override
  String get specialAutomatic => 'Según el servidor';

  @override
  String get specialNone => 'Ninguna';

  @override
  String get specialChosen => 'Elegida por ti';

  @override
  String get listsHeading => 'Listas';

  @override
  String get listOrder => 'Orden';

  @override
  String get orderNewest => 'Más recientes primero';

  @override
  String get orderOldest => 'Más antiguos primero';

  @override
  String get orderSender => 'Por remitente';

  @override
  String get listThreads => 'Agrupar en conversaciones';

  @override
  String get listThreadsNote =>
      'Desactivado, cada correo tiene su propia fila.';

  @override
  String get swipeRight => 'Deslizar a la derecha';

  @override
  String get swipeLeft => 'Deslizar a la izquierda';

  @override
  String get swipeRead => 'Leído o no leído';

  @override
  String get swipeStar => 'Destacar';

  @override
  String get swipeMove => 'Mover a…';

  @override
  String get swipeNothing => 'Nada';

  @override
  String get quotaLabel => 'Almacenamiento';

  @override
  String quotaUsed(String used, String limit) {
    return '$used de $limit';
  }

  @override
  String get quotaNearlyFull =>
      'Casi lleno. Elimina o archiva algunos correos, o puede que no lleguen los nuevos.';

  @override
  String draggedEmails(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos',
      one: '1 correo',
    );
    return '$_temp0';
  }

  @override
  String get shortcutStar => 'Destacar o quitar el destacado';

  @override
  String badgeTitle(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Piuma Mail ($count)',
      zero: 'Piuma Mail',
    );
    return '$_temp0';
  }

  @override
  String badgeUnread(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count correos sin leer',
      one: '1 correo sin leer',
    );
    return '$_temp0';
  }

  @override
  String get moreShort => 'Más';

  @override
  String get swipeNote =>
      'Los deslizamientos funcionan en teléfonos y tabletas. En el ordenador, las mismas acciones están en la barra, los menús y los atajos de teclado.';

  @override
  String folderDeleteProtected(String name, String inside) {
    return '«$name» no se puede eliminar: contiene $inside, que se eliminaría con ella.';
  }

  @override
  String get specialRefused =>
      'Esa carpeta no puede hacer este trabajo: es la bandeja de entrada o ya hace otro que borraría correo.';

  @override
  String get fileTypeImages => 'Imágenes';

  @override
  String get fileTypeEmail => 'Mensaje de correo';

  @override
  String get transferTitle => 'Importar y exportar';

  @override
  String get transferSubtitle =>
      'Mueve correo y ajustes desde y hacia otras apps de correo.';

  @override
  String get transferMail => 'Correo';

  @override
  String get transferExportTitle => 'Exportar correo';

  @override
  String get transferExportHint =>
      'Una carpeta como un archivo .mbox, que abren Thunderbird, Apple Mail y otras, o como un ZIP de archivos .eml.';

  @override
  String get transferFrom => 'Desde';

  @override
  String get transferInto => 'En';

  @override
  String get transferChooseFolder => 'Elige una carpeta';

  @override
  String get transferChooseAccount => 'Elige una cuenta';

  @override
  String get transferFormat => 'Formato';

  @override
  String get transferFormatMbox => 'Archivo .mbox';

  @override
  String get transferFormatZip => 'ZIP de .eml';

  @override
  String get transferExportButton => 'Exportar…';

  @override
  String get transferImportTitle => 'Importar correo';

  @override
  String get transferImportHint =>
      'Archivos .eml y .mbox de Thunderbird, Apple Mail o un Takeout de Gmail. Los mensajes que la carpeta ya tiene se omiten.';

  @override
  String get transferImportButton => 'Elegir archivos…';

  @override
  String get transferSettings => 'Ajustes';

  @override
  String get transferSettingsExport => 'Exportar ajustes';

  @override
  String get transferSettingsExportHint =>
      'Cuentas, firmas y apariencia en un archivo. Las contraseñas nunca se incluyen.';

  @override
  String get transferSettingsImport => 'Importar ajustes';

  @override
  String get transferSettingsImportHint =>
      'Rellena las cuentas desde un archivo de ajustes; inicias sesión en cada una tú mismo.';

  @override
  String get transferSettingsImportButton => 'Importar…';

  @override
  String transferExporting(String folder) {
    return 'Exportando $folder';
  }

  @override
  String transferImporting(String folder) {
    return 'Importando en $folder';
  }

  @override
  String transferMessagesSoFar(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString mensajes',
      one: '1 mensaje',
    );
    return '$_temp0';
  }

  @override
  String transferExported(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString mensajes exportados',
      one: '1 mensaje exportado',
      zero: 'No se exportó nada',
    );
    return '$_temp0';
  }

  @override
  String transferImported(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString mensajes importados',
      one: '1 mensaje importado',
      zero: 'Nada nuevo que importar',
    );
    return '$_temp0';
  }

  @override
  String get transferExportStopped =>
      'Exportación detenida. No se escribió ningún archivo.';

  @override
  String get transferImportStopped =>
      'Importación detenida. Lo importado se queda; vuelve a importar para continuar.';

  @override
  String transferDuplicates(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString ya estaban en la carpeta.',
      one: '1 ya estaba en la carpeta.',
    );
    return '$_temp0';
  }

  @override
  String transferSkippedCount(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString omitidos:',
      one: '1 omitido:',
    );
    return '$_temp0';
  }

  @override
  String transferSkippedMore(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    return 'y $countString más';
  }

  @override
  String get transferOffline =>
      'No se pudo conectar con el servidor, así que solo se exportó el correo descargado en este dispositivo.';

  @override
  String transferRebuilt(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          '$countString mensajes vienen de la copia de este dispositivo, sin adjuntos.',
      one: '1 mensaje viene de la copia de este dispositivo, sin adjuntos.',
    );
    return '$_temp0';
  }

  @override
  String get transferExportFailed =>
      'No se pudo escribir el archivo. Comprueba que haya espacio y prueba otra carpeta.';

  @override
  String get transferImportFailed =>
      'El servidor dejó de responder. Vuelve a importar para continuar: nada se importa dos veces.';

  @override
  String get transferBusy => 'Ya hay otra importación o exportación en curso.';

  @override
  String get transferSkipNotMail => 'no es un correo';

  @override
  String get transferSkipTooLarge => 'demasiado grande para el servidor';

  @override
  String get transferSkipNotDownloaded =>
      'nunca descargado en este dispositivo';

  @override
  String get transferSkipGone => 'ya no está en el servidor';

  @override
  String get transferSkipNotAFile => 'no es un archivo';

  @override
  String get transferSkipUnreadable => 'no se pudo leer';

  @override
  String get transferSkipRefused => 'rechazado por el servidor';

  @override
  String get transferDone => 'Hecho';

  @override
  String get transferShowFile => 'Abrir';

  @override
  String get transferFolderExport => 'Exportar carpeta…';

  @override
  String transferExportFolderTitle(String name) {
    return 'Exportar «$name»';
  }

  @override
  String transferExportFolderNote(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString correos, descargados enteros del servidor.',
      one: '1 correo, descargado entero del servidor.',
      zero: 'Este dispositivo aún no conoce correos en ella.',
    );
    return '$_temp0';
  }

  @override
  String get transferInFile => 'En este archivo';

  @override
  String get transferAdd => 'Añadir';

  @override
  String get transferAdded => 'Añadida';

  @override
  String get transferSettingsApply => 'Aplicar firmas y apariencia';

  @override
  String transferSettingsSignatures(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString firmas',
      one: '1 firma',
      zero: 'Sin firmas',
    );
    return '$_temp0';
  }

  @override
  String transferSettingsApplied(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString firmas añadidas.',
      one: '1 firma añadida.',
      zero: 'Ninguna firma nueva.',
    );
    return '$_temp0';
  }

  @override
  String transferSignaturesWaiting(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          '$countString firmas esperan a sus cuentas: aplica de nuevo cuando las añadas.',
      one: '1 firma espera a su cuenta: aplica de nuevo cuando la añadas.',
    );
    return '$_temp0';
  }

  @override
  String transferGroupsAdded(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString grupos añadidos',
      one: '1 grupo añadido',
    );
    return '$_temp0';
  }

  @override
  String transferTemplatesAdded(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString plantillas añadidas',
      one: '1 plantilla añadida',
    );
    return '$_temp0';
  }

  @override
  String transferLabelsAdded(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString etiquetas añadidas',
      one: '1 etiqueta añadida',
    );
    return '$_temp0';
  }

  @override
  String transferGroupsWaiting(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          '$countString grupos esperan a sus cuentas: aplica de nuevo cuando las añadas.',
      one: '1 grupo espera a sus cuentas: aplica de nuevo cuando las añadas.',
    );
    return '$_temp0';
  }

  @override
  String get transferSettingsNotFile =>
      'Este no es un archivo de ajustes de Piuma.';

  @override
  String get transferSettingsNewer =>
      'Este archivo viene de una versión más reciente de Piuma. Actualiza la app para leerlo.';

  @override
  String transferSettingsSaved(String name) {
    return 'Ajustes guardados como $name';
  }

  @override
  String get transferSettingsNotSaved => 'No se pudieron guardar los ajustes.';

  @override
  String get transferSettingsNotApplied =>
      'No se pudieron aplicar los ajustes.';

  @override
  String get fileTypeMbox => 'Archivo de buzón';

  @override
  String get fileTypeZip => 'Archivo ZIP';

  @override
  String get fileTypeSettings => 'Ajustes de Piuma';

  @override
  String get fileTypeMailFiles => 'Archivos de correo';

  @override
  String get transferSelectionExport => 'Exportar como .mbox…';

  @override
  String transferExportingMessages(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Exportando $countString mensajes',
      one: 'Exportando 1 mensaje',
    );
    return '$_temp0';
  }

  @override
  String get lockSetting => 'Bloquear Piuma';

  @override
  String get lockSettingHint =>
      'Pedir tu PIN, o el desbloqueo de este dispositivo, para abrir Piuma.';

  @override
  String get lockAfter => 'Bloquear tras';

  @override
  String get lockAfterNow => 'Al momento';

  @override
  String lockAfterMinutes(int count) {
    return '$count min';
  }

  @override
  String get lockDeviceSetting => 'Desbloquear con este dispositivo';

  @override
  String get lockDeviceHint =>
      'Huella, cara o bloqueo de pantalla. El PIN también funciona siempre.';

  @override
  String get lockDeviceHintWindows =>
      'Windows Hello: cara, huella o su PIN. El PIN de Piuma también funciona siempre.';

  @override
  String get lockDeviceHintApple =>
      'Touch ID, Face ID o la contraseña del dispositivo. El PIN también funciona siempre.';

  @override
  String get lockPinLabel => 'PIN';

  @override
  String get lockPinHint =>
      'Se guarda solo como hash lento en el llavero del sistema.';

  @override
  String get lockChangePin => 'Cambiar PIN';

  @override
  String get lockChoosePin => 'Elige un PIN';

  @override
  String get lockPinWarning =>
      'De 4 a 12 cifras. Si lo olvidas, solo el desbloqueo de este dispositivo abre Piuma, o borrar los datos de Piuma del dispositivo. No hay otra forma de volver a entrar.';

  @override
  String get lockNewPin => 'PIN nuevo';

  @override
  String get lockPinAgain => 'Escríbelo otra vez';

  @override
  String get lockSavePin => 'Guardar PIN';

  @override
  String get lockPinRule => 'Un PIN tiene de 4 a 12 cifras.';

  @override
  String get lockPinMismatch => 'Los dos PIN no coinciden.';

  @override
  String get lockNoKeychain =>
      'El llavero del sistema no pudo guardar el PIN, así que el bloqueo está desactivado. En Linux, Piuma necesita GNOME Keyring, KWallet u otro Secret Service.';

  @override
  String get lockSettingNote =>
      'Con el bloqueo activado, las notificaciones nunca muestran tu correo, ni siquiera con Piuma desbloqueado: dicen solo «Mensajes nuevos», sin remitente, asunto ni botones. Piuma también se oculta en las apps recientes. El bloqueo deja a los demás fuera de la app; no cifra el correo guardado en este dispositivo.';

  @override
  String get noticeLocked => 'Mensajes nuevos';

  @override
  String get lockTitle => 'Piuma está bloqueado';

  @override
  String get lockDevicePrompt => 'Desbloquea para ver tu correo.';

  @override
  String get lockPinPrompt => 'Escribe tu PIN para ver tu correo.';

  @override
  String get lockReason => 'Desbloquear Piuma Mail';

  @override
  String get lockUnlock => 'Desbloquear';

  @override
  String get lockUsePin => 'Usar el PIN';

  @override
  String get lockUseDevice => 'Usar el desbloqueo del dispositivo';

  @override
  String get lockWrongPin => 'PIN incorrecto.';

  @override
  String lockWait(String time) {
    return 'Demasiados intentos fallidos. Vuelve a probar en $time.';
  }

  @override
  String get lockForgot =>
      '¿Olvidaste el PIN? Solo borrar los datos de Piuma de este dispositivo lo vuelve a abrir; luego se añaden de nuevo las cuentas.';

  @override
  String get lockForgotDevice =>
      '¿Olvidaste el PIN? Desbloquea con este dispositivo. Si no, solo borrar los datos de Piuma del dispositivo lo vuelve a abrir.';

  @override
  String get lockPinUnreadable =>
      'El llavero del sistema no devolvió el PIN a Piuma. Desbloquea con este dispositivo, o vuelve a probar cuando el llavero esté abierto.';

  @override
  String get lockPinMissing =>
      'El bloqueo de Piuma está activado, pero el llavero del sistema no tiene su PIN. Desbloquea con este dispositivo; sin él, solo borrar los datos de Piuma del dispositivo lo vuelve a abrir.';

  @override
  String get lockTriesNotKept =>
      'Piuma no pudo anotar este intento en el llavero del sistema, así que ahora no puede comprobar el PIN. Vuelve a probar en un momento.';

  @override
  String get contactsTitle => 'Contactos';

  @override
  String get contactsSwitch => 'Sugerirlos al escribir una dirección';

  @override
  String contactsSynced(int count, String ago) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$countString contactos · sincronizados $ago',
      one: '1 contacto · sincronizado $ago',
    );
    return '$_temp0';
  }

  @override
  String get contactsWaiting => 'Esperando para sincronizar';

  @override
  String get contactsYesterday => 'ayer';

  @override
  String contactsOnDate(String date) {
    return 'el $date';
  }

  @override
  String contactsFoundWithAccount(String server) {
    return 'CardDAV $server · encontrado con la cuenta';
  }

  @override
  String contactsTypedAddress(String server) {
    return 'CardDAV $server · la dirección que escribiste';
  }

  @override
  String contactsSignedInAs(String server, String user) {
    return 'CardDAV $server · sesión iniciada como $user';
  }

  @override
  String get contactsSyncNow => 'Sincronizar ahora';

  @override
  String get contactsChangeAddress => 'Cambiar dirección';

  @override
  String get contactsTryAgain => 'Reintentar';

  @override
  String contactsLooking(String domain) {
    return 'Buscando una libreta de direcciones en $domain…';
  }

  @override
  String contactsSyncing(int done, int total) {
    final intl.NumberFormat doneNumberFormat = intl.NumberFormat.decimalPattern(
      localeName,
    );
    final String doneString = doneNumberFormat.format(done);
    final intl.NumberFormat totalNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String totalString = totalNumberFormat.format(total);

    return 'Sincronizando · $doneString de $totalString';
  }

  @override
  String get contactsSyncingStart => 'Sincronizando…';

  @override
  String contactsNotFound(String domain) {
    return 'No se encontró ninguna libreta de direcciones para $domain. Si tu proveedor tiene una, pega su dirección.';
  }

  @override
  String contactsNotFoundShort(String domain) {
    return 'No se encontró ninguna libreta de direcciones para $domain.';
  }

  @override
  String get contactsEnterAddress => 'Escribir su dirección';

  @override
  String get contactsAddressLabel => 'Dirección de la libreta';

  @override
  String get contactsUsesAccount =>
      'Usa el usuario y la contraseña de esta cuenta.';

  @override
  String contactsSignsInAs(String email) {
    return 'Inicia sesión como $email con la contraseña de esta cuenta.';
  }

  @override
  String get contactsOtherSignIn => 'Usar otro inicio de sesión';

  @override
  String get contactsAccountSignIn => 'Usar el inicio de sesión de esta cuenta';

  @override
  String get contactsUsername => 'Usuario';

  @override
  String get contactsConnect => 'Conectar';

  @override
  String get contactsSheetTitle => 'Libreta de direcciones';

  @override
  String get contactsSheetBody =>
      'Pega la dirección CardDAV que te da tu proveedor (Nextcloud, Radicale, Baïkal, mailbox.org…).';

  @override
  String contactsCantSignIn(String server) {
    return 'No se puede iniciar sesión en $server';
  }

  @override
  String contactsCantReach(String server) {
    return 'No se puede conectar con $server';
  }

  @override
  String get contactsUntrusted =>
      'No se leyó una libreta de direcciones de otro servidor, para proteger tu contraseña';

  @override
  String contactsLastSynced(String problem, String ago) {
    return '$problem · última sincronización $ago';
  }

  @override
  String contactsStillSuggested(int count) {
    final intl.NumberFormat countNumberFormat =
        intl.NumberFormat.decimalPattern(localeName);
    final String countString = countNumberFormat.format(count);

    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          'Los $countString contactos que ya están aquí se siguen sugiriendo.',
      one: 'El contacto que ya está aquí se sigue sugiriendo.',
      zero: 'Todavía no se ha sincronizado nada.',
    );
    return '$_temp0';
  }

  @override
  String get contactsWrongPassword => 'Usuario o contraseña incorrectos.';

  @override
  String get contactsNoBookThere =>
      'No se encontró ninguna libreta de direcciones ahí. Comprueba la dirección.';

  @override
  String get contactsInsecure => 'La dirección debe empezar por https://.';

  @override
  String get contactsUsernameNeeded =>
      'El acceso propio de la libreta necesita un nombre de usuario.';

  @override
  String get contactsNoSignInInAddress =>
      'Quita el nombre de usuario y la contraseña de la dirección: escríbelos abajo.';

  @override
  String get contactsUntrustedAddress =>
      'El servidor envió el acceso a otro servidor, así que no se siguió. Revisa la dirección.';

  @override
  String contactsProviderNeedsOk(String provider) {
    return '$provider necesita tu permiso para que Piuma pueda leer tus contactos.';
  }

  @override
  String contactsProviderOkNote(String provider) {
    return 'Abre la página de $provider una sola vez. Los contactos solo llegan a este dispositivo; Piuma nunca los cambia.';
  }

  @override
  String get contactsAllowInBrowser => 'Permitir en el navegador';

  @override
  String contactsProviderDeclined(String provider) {
    return '$provider no compartió tus contactos. En la página de $provider, marca la casilla de los contactos.';
  }

  @override
  String get contactsMailKeepsWorking =>
      'Tu correo sigue funcionando de todos modos.';

  @override
  String contactsFromProvider(String provider) {
    return 'CardDAV · $provider';
  }

  @override
  String contactsProviderCantRead(String provider) {
    return 'Ahora no se pueden leer tus contactos de $provider.';
  }

  @override
  String get contactTag => 'Contacto';

  @override
  String get contactLabelWork => 'trabajo';

  @override
  String get contactLabelHome => 'casa';

  @override
  String contactAddressWithLabel(String email, String label) {
    return '$email · $label';
  }

  @override
  String get syncExistingTitle => 'Encontramos un espacio existente';

  @override
  String syncExistingBody(String email) {
    return '$email ya guarda un espacio de sincronización cifrado. Vincula este dispositivo para mantener tus cuentas y ajustes existentes, o empieza de nuevo con un espacio nuevo.';
  }

  @override
  String get syncExistingLink => 'Vincular a tu espacio existente';

  @override
  String get syncStartOver => 'Empezar de nuevo';

  @override
  String get syncStartOverAsk => '¿Empezar de nuevo con un espacio nuevo?';

  @override
  String syncStartOverBody(String email) {
    return 'Esto reemplaza permanentemente el espacio cifrado en $email por las cuentas y ajustes de este dispositivo. Los demás dispositivos que lo usan dejarán de sincronizarse.';
  }

  @override
  String get syncLookupFailedTitle =>
      'No se pudo comprobar si existe un espacio de sincronización';

  @override
  String syncLookupFailedBody(String email) {
    return 'Tu cuenta está conectada, pero Piuma no pudo comprobar si $email ya tiene un espacio de sincronización. Inténtalo de nuevo ahora o vincúlalo más tarde en Ajustes › Dispositivos y sincronización.';
  }

  @override
  String get syncTurnedOffLocal =>
      'La sincronización está desactivada en este dispositivo. Como Piuma no pudo acceder a tu espacio, los otros dispositivos seguirán mostrando este dispositivo hasta que lo desvincules desde uno de ellos.';

  @override
  String get accountRemoveSyncHome =>
      'Este buzón guarda tu espacio de sincronización cifrado. Mueve la sincronización a otro buzón o desactívala antes de eliminar la cuenta.';

  @override
  String accountRemoveMoveSync(String email) {
    return 'Mover la sincronización a $email';
  }

  @override
  String get accountRemoveTurnOffSync =>
      'Desactivar sincronización en este dispositivo';

  @override
  String get syncHomeMissingStatus => 'Falta el buzón de sincronización';

  @override
  String syncHomeMissingTitle(String email) {
    return '$email no está configurado en este dispositivo';
  }

  @override
  String syncHomeMissingBody(String email) {
    return 'Tu espacio de sincronización está en $email, que no figura entre las cuentas de este dispositivo. Añade esa cuenta para reanudar la sincronización o desactívala aquí.';
  }

  @override
  String get syncHomeMissingAdd => 'Añadir cuenta';

  @override
  String get syncIdentityLostTitle =>
      'Falta la clave de sincronización de este dispositivo';

  @override
  String get syncIdentityLostBody =>
      'La clave que usaba este dispositivo para abrir tu espacio de sincronización ya no está en el llavero del sistema. Vuelve a vincular este dispositivo desde otro o con tu frase de recuperación, o desactiva la sincronización aquí.';

  @override
  String syncLastSynced(String ago) {
    return 'Última sincronización $ago';
  }

  @override
  String syncFailWrongPassword(String email) {
    return 'Vuelve a iniciar sesión en $email para reanudar la sincronización.';
  }

  @override
  String get syncFailKeychain =>
      'No se pudo leer tu clave de sincronización desde el llavero del sistema.';

  @override
  String get syncFailNoKeyring =>
      'No hay ningún llavero del sistema en ejecución en este dispositivo, por lo que la sincronización no puede guardar su clave.';

  @override
  String get syncErrorTitle => 'No se pudo sincronizar ahora';

  @override
  String get syncRetry => 'Intentar de nuevo';

  @override
  String get syncRowAttention => 'Requiere atención';

  @override
  String get syncRowOffline => 'Sin conexión';

  @override
  String get syncRowPaused => 'En pausa';

  @override
  String get syncClockSkewTitle => 'Comprueba el reloj de este dispositivo';

  @override
  String get syncClockSkewBody =>
      'El reloj de este dispositivo difiere mucho del de tus otros dispositivos o del servidor de correo. Ajusta la fecha y hora automáticamente para que los cambios y códigos de vinculación funcionen de forma fiable.';

  @override
  String get syncKeychainUnavailableStatus =>
      'Esperando al llavero del sistema';

  @override
  String get syncKeychainUnavailableTitle =>
      'El llavero del sistema no está disponible';

  @override
  String get syncKeychainUnavailableBody =>
      'Piuma no pudo acceder al llavero del sistema para iniciar la sincronización. Desbloquea el llavero o inténtalo de nuevo — Piuma seguirá reintentándolo automáticamente.';

  @override
  String pairOAuthBody(String provider) {
    return 'Este buzón inicia sesión con $provider. Continúa en tu navegador y tu otro dispositivo confirmará automáticamente.';
  }

  @override
  String pairOAuthUnavailable(String provider) {
    return 'Esta compilación no puede iniciar sesión en $provider desde un código QR. Elige Iniciar sesión en su lugar para configurarlo con tu propio ID de cliente.';
  }

  @override
  String get inviteCalendarError => 'No se pudo comprobar tu calendario';

  @override
  String get inviteAddToGoogleCalendar => 'Añadir a Google Calendar';

  @override
  String get contactsGoogleAppPassword =>
      'Contactos de Google no funciona con una contraseña de aplicación.';

  @override
  String get contactsGoogleAppPasswordPhone =>
      'Puedes usar los contactos de tu teléfono en Ajustes › Privacidad y seguridad, o importar un archivo .vcf exportado desde Contactos de Google. Tu correo sigue funcionando de todos modos.';

  @override
  String get contactsGoogleAppPasswordDesktop =>
      'Exporta tus contactos desde Contactos de Google como archivo .vcf o usa los contactos de tu teléfono en el móvil. Tu correo sigue funcionando de todos modos.';
}
