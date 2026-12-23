part of '../vault.dart';

/// The Vault tile at the top of the phone list (`ZonesToApprove`,
/// variant 2): what is next, in the accent when something needs you.
class VaultTile extends StatelessWidget {
  const VaultTile({
    super.key,
    required this.status,
    required this.onTap,
    this.urgent = false,
  });

  /// "Due tomorrow".
  final String status;

  /// A bill due or a payment that failed: the line in the accent.
  final bool urgent;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    return ZoneTile(
      icon: PiumaIcon.vault,
      title: l.folderVault,
      line: status,
      strong: urgent,
      semanticLabel: l.vaultTileLabel(status),
      onTap: onTap,
    );
  }
}

/// A zone in the slim strip at the top of the phone list
/// (`ZonesToApprove`, variant 2): its icon, its name, and a short line of
/// what is new ("3 new", "Due tomorrow"), in the accent when [strong].
/// It scrolls away with the emails.
class ZoneTile extends StatelessWidget {
  const ZoneTile({
    super.key,
    required this.icon,
    required this.title,
    required this.line,
    required this.semanticLabel,
    required this.onTap,
    this.strong = false,
  });

  final PiumaIcon icon;
  final String title;
  final String line;
  final bool strong;
  final String semanticLabel;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: semanticLabel,
      child: ExcludeSemantics(
        child: Container(
          height: 52,
          padding: const EdgeInsets.symmetric(horizontal: PiumaSpace.s8),
          decoration: BoxDecoration(
            color: c.bg,
            borderRadius: BorderRadius.circular(PiumaRadius.row),
          ),
          child: Row(
            children: [
              PiumaIconView(icon, size: 15, color: c.accentText),
              const SizedBox(width: 6),
              Expanded(
                child: Column(
                  mainAxisAlignment: MainAxisAlignment.center,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: PiumaType.body.copyWith(
                        fontSize: 12.5,
                        height: 1.25,
                        fontWeight: FontWeight.w600,
                        color: c.fg,
                      ),
                    ),
                    Text(
                      line,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: PiumaType.small.copyWith(
                        fontSize: 11.5,
                        height: 1.25,
                        color: strong ? c.accentText : c.muted,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
