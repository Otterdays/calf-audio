import 'dart:convert';
import 'dart:ffi';
import 'dart:io';

enum PlayerState { stopped, playing, paused, finished }

class CalfMetadata {
  final String path;
  final String filename;
  final String title;
  final String artist;
  final String album;
  final String genre;
  final int year;
  final int track;
  final double durationSecs;
  final double bitrateKbps;
  final int sampleRate;
  final int channels;
  final String profile;
  final int fileBytes;

  CalfMetadata({
    required this.path,
    required this.filename,
    required this.title,
    required this.artist,
    required this.album,
    required this.genre,
    required this.year,
    required this.track,
    required this.durationSecs,
    required this.bitrateKbps,
    required this.sampleRate,
    required this.channels,
    required this.profile,
    required this.fileBytes,
  });

  String get displayTitle =>
      title.trim().isNotEmpty ? title.trim() : filename.replaceAll(RegExp(r'\.calf$', caseSensitive: false), '');

  String get displayArtist => artist.trim().isNotEmpty ? artist.trim() : 'Unknown Artist';
  String get displayAlbum => album.trim().isNotEmpty ? album.trim() : 'Unknown Album';
}

typedef _AllocNative = Pointer<Uint8> Function(IntPtr size);
typedef _AllocDart = Pointer<Uint8> Function(int size);

typedef _DeallocNative = Void Function(Pointer<Uint8> ptr, IntPtr size);
typedef _DeallocDart = void Function(Pointer<Uint8> ptr, int size);

typedef _FreeStrNative = Void Function(Pointer<Int8> ptr);
typedef _FreeStrDart = void Function(Pointer<Int8> ptr);

typedef _InfoJsonNative = Pointer<Int8> Function(Pointer<Int8> path);
typedef _InfoJsonDart = Pointer<Int8> Function(Pointer<Int8> path);

typedef _EncodeWavNative = Pointer<Int8> Function(
  Pointer<Int8> wavPath,
  Pointer<Int8> outPath,
  Pointer<Int8> profile,
  Pointer<Int8> title,
  Pointer<Int8> artist,
  Pointer<Int8> album,
  Uint16 year,
);
typedef _EncodeWavDart = Pointer<Int8> Function(
  Pointer<Int8> wavPath,
  Pointer<Int8> outPath,
  Pointer<Int8> profile,
  Pointer<Int8> title,
  Pointer<Int8> artist,
  Pointer<Int8> album,
  int year,
);

typedef _PlayerNewNative = Pointer<Void> Function();
typedef _PlayerNewDart = Pointer<Void> Function();

typedef _PlayerFreeNative = Void Function(Pointer<Void> player);
typedef _PlayerFreeDart = void Function(Pointer<Void> player);

typedef _PlayerLoadNative = Int32 Function(Pointer<Void> player, Pointer<Int8> path);
typedef _PlayerLoadDart = int Function(Pointer<Void> player, Pointer<Int8> path);

typedef _PlayerCmdNative = Int32 Function(Pointer<Void> player);
typedef _PlayerCmdDart = int Function(Pointer<Void> player);

typedef _PlayerSeekNative = Int32 Function(Pointer<Void> player, Double seconds);
typedef _PlayerSeekDart = int Function(Pointer<Void> player, double seconds);

typedef _PlayerVolNative = Void Function(Pointer<Void> player, Float vol);
typedef _PlayerVolDart = void Function(Pointer<Void> player, double vol);

typedef _PlayerStateNative = Uint8 Function(Pointer<Void> player);
typedef _PlayerStateDart = int Function(Pointer<Void> player);

typedef _PlayerF64Native = Double Function(Pointer<Void> player);
typedef _PlayerF64Dart = double Function(Pointer<Void> player);

typedef _PlayerErrNative = Pointer<Int8> Function(Pointer<Void> player);
typedef _PlayerErrDart = Pointer<Int8> Function(Pointer<Void> player);

class CalfCore {
  final DynamicLibrary _lib;
  late final _AllocDart _alloc;
  late final _DeallocDart _dealloc;
  late final _FreeStrDart _freeStr;
  late final _InfoJsonDart _infoJson;
  late final _PlayerNewDart _playerNew;
  late final _PlayerFreeDart _playerFree;
  late final _PlayerLoadDart _playerLoad;
  late final _PlayerCmdDart _playerPlay;
  late final _PlayerCmdDart _playerPause;
  late final _PlayerCmdDart _playerStop;
  late final _PlayerSeekDart _playerSeek;
  late final _PlayerVolDart _playerSetVolume;
  late final _PlayerStateDart _playerState;
  late final _PlayerF64Dart _playerPos;
  late final _PlayerF64Dart _playerDur;
  late final _PlayerErrDart _playerLastError;

  Pointer<Void> _player = nullptr;

  CalfCore._(this._lib) {
    _alloc = _lib.lookupFunction<_AllocNative, _AllocDart>('calf_alloc');
    _dealloc = _lib.lookupFunction<_DeallocNative, _DeallocDart>('calf_dealloc');
    _freeStr = _lib.lookupFunction<_FreeStrNative, _FreeStrDart>('calf_free_string');
    _infoJson = _lib.lookupFunction<_InfoJsonNative, _InfoJsonDart>('calf_info_json');
    _playerNew = _lib.lookupFunction<_PlayerNewNative, _PlayerNewDart>('calf_player_new');
    _playerFree = _lib.lookupFunction<_PlayerFreeNative, _PlayerFreeDart>('calf_player_free');
    _playerLoad = _lib.lookupFunction<_PlayerLoadNative, _PlayerLoadDart>('calf_player_load');
    _playerPlay = _lib.lookupFunction<_PlayerCmdNative, _PlayerCmdDart>('calf_player_play');
    _playerPause = _lib.lookupFunction<_PlayerCmdNative, _PlayerCmdDart>('calf_player_pause');
    _playerStop = _lib.lookupFunction<_PlayerCmdNative, _PlayerCmdDart>('calf_player_stop');
    _playerSeek = _lib.lookupFunction<_PlayerSeekNative, _PlayerSeekDart>('calf_player_seek');
    _playerSetVolume = _lib.lookupFunction<_PlayerVolNative, _PlayerVolDart>('calf_player_set_volume');
    _playerState = _lib.lookupFunction<_PlayerStateNative, _PlayerStateDart>('calf_player_state');
    _playerPos = _lib.lookupFunction<_PlayerF64Native, _PlayerF64Dart>('calf_player_position_seconds');
    _playerDur = _lib.lookupFunction<_PlayerF64Native, _PlayerF64Dart>('calf_player_duration_seconds');
    _playerLastError = _lib.lookupFunction<_PlayerErrNative, _PlayerErrDart>('calf_player_last_error');
    _player = _playerNew();
  }

  static DynamicLibrary _openLibrary() {
    if (Platform.isAndroid) {
      return DynamicLibrary.open('libcalf_core.so');
    }

    final envPath = Platform.environment['CALF_CORE_LIB'];
    final exeDir = File(Platform.resolvedExecutable).parent.path;
    final libName = Platform.isMacOS
        ? 'libcalf_core.dylib'
        : Platform.isWindows
            ? 'calf_core.dll'
            : 'libcalf_core.so';

    final candidates = <String>[
      if (envPath != null && envPath.isNotEmpty) envPath,
      '$exeDir/lib/$libName',
      '$exeDir/$libName',
      '../calf_core/target/release/$libName',
      '../calf_core/target/debug/$libName',
      'player/calf_core/target/release/$libName',
      'player/calf_core/target/debug/$libName',
      '/home/ryan/Desktop/AI/new-gen-yt2mp3/player/calf_core/target/release/$libName',
      '/home/ryan/Desktop/AI/new-gen-yt2mp3/player/calf_core/target/debug/$libName',
      libName,
    ];

    Object? lastErr;
    for (final path in candidates) {
      if (path != libName && !File(path).existsSync()) continue;
      try {
        return DynamicLibrary.open(path);
      } catch (e) {
        lastErr = e;
      }
    }
    throw StateError('Could not load $libName (build player/calf_core first). Last error: $lastErr');
  }

  static CalfCore open() => CalfCore._(_openLibrary());

  /// Stateless WAV -> .calf encoder safe to run inside Isolate.run().
  static Map<String, dynamic> encodeWavFile({
    required String wavPath,
    required String outPath,
    required String profile,
    String title = '',
    String artist = '',
    String album = '',
    int year = 0,
  }) {
    final lib = _openLibrary();
    final alloc = lib.lookupFunction<_AllocNative, _AllocDart>('calf_alloc');
    final dealloc = lib.lookupFunction<_DeallocNative, _DeallocDart>('calf_dealloc');
    final freeStr = lib.lookupFunction<_FreeStrNative, _FreeStrDart>('calf_free_string');
    final encodeFn = lib.lookupFunction<_EncodeWavNative, _EncodeWavDart>('calf_encode_wav_file');

    final allocated = <(Pointer<Uint8>, int)>[];
    Pointer<Int8> toC(String s) {
      final bytes = utf8.encode(s);
      final size = bytes.length + 1;
      final ptr = alloc(size);
      final view = ptr.asTypedList(size);
      view.setAll(0, bytes);
      view[bytes.length] = 0;
      allocated.add((ptr, size));
      return ptr.cast<Int8>();
    }

    try {
      final resPtr = encodeFn(
        toC(wavPath),
        toC(outPath),
        toC(profile),
        toC(title),
        toC(artist),
        toC(album),
        year.clamp(0, 65535),
      );
      if (resPtr == nullptr) {
        return {'ok': false, 'error': 'Encoder returned null'};
      }
      try {
        final bytes = <int>[];
        var i = 0;
        while (true) {
          final b = resPtr[i];
          if (b == 0) break;
          bytes.add(b & 0xFF);
          i++;
        }
        final jsonStr = utf8.decode(bytes, allowMalformed: true);
        return jsonDecode(jsonStr) as Map<String, dynamic>;
      } finally {
        freeStr(resPtr);
      }
    } finally {
      for (final (ptr, size) in allocated) {
        dealloc(ptr, size);
      }
    }
  }

  T _withCString<T>(String s, T Function(Pointer<Int8>) fn) {
    final bytes = utf8.encode(s);
    final size = bytes.length + 1;
    final ptr = _alloc(size);
    final view = ptr.asTypedList(size);
    view.setAll(0, bytes);
    view[bytes.length] = 0;
    try {
      return fn(ptr.cast<Int8>());
    } finally {
      _dealloc(ptr, size);
    }
  }

  String _takeCString(Pointer<Int8> ptr) {
    if (ptr == nullptr) return '';
    try {
      final bytes = <int>[];
      var i = 0;
      while (true) {
        final b = ptr[i];
        if (b == 0) break;
        bytes.add(b & 0xFF);
        i++;
      }
      return utf8.decode(bytes, allowMalformed: true);
    } finally {
      _freeStr(ptr);
    }
  }

  CalfMetadata? probeFile(String path) {
    final jsonStr = _withCString(path, (cpath) => _takeCString(_infoJson(cpath)));
    if (jsonStr.isEmpty) return null;
    try {
      final map = jsonDecode(jsonStr) as Map<String, dynamic>;
      final filename = path.split(Platform.pathSeparator).last;
      return CalfMetadata(
        path: path,
        filename: filename,
        title: (map['title'] as String?) ?? '',
        artist: (map['artist'] as String?) ?? '',
        album: (map['album'] as String?) ?? '',
        genre: (map['genre'] as String?) ?? '',
        year: (map['year'] as num?)?.toInt() ?? 0,
        track: (map['track'] as num?)?.toInt() ?? 0,
        durationSecs: (map['duration_secs'] as num?)?.toDouble() ?? 0.0,
        bitrateKbps: (map['bitrate_kbps'] as num?)?.toDouble() ?? 0.0,
        sampleRate: (map['sample_rate'] as num?)?.toInt() ?? 44100,
        channels: (map['channels'] as num?)?.toInt() ?? 2,
        profile: (map['profile'] as String?) ?? 'balanced',
        fileBytes: (map['file_bytes'] as num?)?.toInt() ?? 0,
      );
    } catch (_) {
      return null;
    }
  }

  bool load(String path) => _withCString(path, (cpath) => _playerLoad(_player, cpath) == 0);
  bool play() => _playerPlay(_player) == 0;
  void pause() => _playerPause(_player);
  void stop() => _playerStop(_player);
  void seek(double seconds) => _playerSeek(_player, seconds);
  void setVolume(double vol) => _playerSetVolume(_player, vol);

  PlayerState get state {
    final s = _playerState(_player);
    if (s >= 0 && s < PlayerState.values.length) {
      return PlayerState.values[s];
    }
    return PlayerState.stopped;
  }

  double get positionSeconds => _playerPos(_player);
  double get durationSeconds => _playerDur(_player);
  String get lastError => _takeCString(_playerLastError(_player));

  void dispose() {
    if (_player != nullptr) {
      _playerFree(_player);
      _player = nullptr;
    }
  }
}
