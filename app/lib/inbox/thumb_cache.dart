import 'dart:typed_data';

/// Previews of files, each asked for once and kept while there is room:
/// past [maxBytes] the ones not looked at for longest go, and are asked for
/// again (the engine keeps its own copy) when they are next shown.
class ThumbCache {
  ThumbCache({this.maxBytes = 20 * 1024 * 1024});

  final int maxBytes;

  /// The one used last at the end.
  final _kept = <String, _Thumb>{};

  /// Bytes of the previews that arrived and are kept.
  int get bytes => _bytes;
  int _bytes = 0;

  /// The preview kept for [key], or the one [make] gives.
  Future<Uint8List?> of(String key, Future<Uint8List?> Function() make) {
    final was = _kept.remove(key);
    if (was != null) {
      _kept[key] = was;
      return was.image;
    }
    final thumb = _Thumb(make());
    _kept[key] = thumb;
    thumb.image.then(
      (image) => _arrived(key, thumb, image),
      // One that failed is asked for again when it is next shown.
      onError: (_) {
        if (identical(_kept[key], thumb)) _kept.remove(key);
      },
    );
    return thumb.image;
  }

  void clear() {
    _kept.clear();
    _bytes = 0;
  }

  void _arrived(String key, _Thumb thumb, Uint8List? image) {
    // Forgotten while on its way.
    if (!identical(_kept[key], thumb)) return;
    thumb.size = image?.lengthInBytes ?? 0;
    _bytes += thumb.size;
    if (_bytes <= maxBytes) return;
    // Those still on their way, and files without one, take no room.
    for (final old in [..._kept.entries]) {
      if (old.value.size == 0) continue;
      _kept.remove(old.key);
      _bytes -= old.value.size;
      if (_bytes <= maxBytes) return;
    }
  }
}

class _Thumb {
  _Thumb(this.image);

  final Future<Uint8List?> image;

  /// Its bytes, once it is here.
  int size = 0;
}
