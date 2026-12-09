import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:isolate';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:youtube_explode_dart/youtube_explode_dart.dart';
import 'calf_ffi.dart';

void main() {
  runApp(const CalfPlayerApp());
}

enum SortField { title, artist, album, year, track, duration }

class CalfPlayerApp extends StatelessWidget {
  const CalfPlayerApp({super.key});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'CALF Player',
      debugShowCheckedModeBanner: false,
      theme: ThemeData(
        useMaterial3: true,
        brightness: Brightness.dark,
        colorSchemeSeed: const Color(0xFF38E8B0),
      ),
      home: const PlayerHome(),
    );
  }
}

class PlayerHome extends StatefulWidget {
  const PlayerHome({super.key});

  @override
  State<PlayerHome> createState() => _PlayerHomeState();
}

class _PlayerHomeState extends State<PlayerHome> {
  static const MethodChannel _androidStorage = MethodChannel('com.calfaudio.calf_player/storage');

  CalfCore? _core;
  String? _initError;

  final TextEditingController _folderCtrl = TextEditingController();
  final TextEditingController _searchCtrl = TextEditingController();
  final TextEditingController _ytUrlCtrl = TextEditingController();

  List<CalfMetadata> _library = [];
  SortField _sortField = SortField.title;
  bool _sortAsc = true;

  String _ytProfile = 'balanced';
  bool _alsoMp3 = false;
  bool _converting = false;

  int _currentIndex = -1;
  PlayerState _state = PlayerState.stopped;
  double _position = 0.0;
  double _duration = 0.0;
  double _volume = 1.0;
  bool _isDraggingSeek = false;
  double _dragSeekValue = 0.0;
  bool _pickingFolder = false;
  bool _saveToPublic = false;
  String _publicFolderLabel = 'Downloads/CALF';
  String? _customFolderLabel;
  String _status = 'Ready';

  Timer? _pollTimer;

  @override
  void initState() {
    super.initState();
    _initCore();
  }

  void _initCore() {
    try {
      _core = CalfCore.open();
      if (Platform.isAndroid) {
        _initAndroidStorage();
      } else {
        _folderCtrl.text = _defaultLibraryDir();
        _scanLibrary();
      }
      _pollTimer = Timer.periodic(const Duration(milliseconds: 200), (_) => _pollPlayback());
    } catch (e) {
      _initError = e.toString();
      _status = 'Failed to load native core: $e';
    }
  }

  Future<void> _initAndroidStorage() async {
    _androidStorage.setMethodCallHandler((call) async {
      if (call.method == 'onFileImported' && call.arguments is String) {
        final path = call.arguments as String;
        _scanLibrary();
        final match = _library.where((t) => t.path == path).toList();
        if (match.isNotEmpty) {
          _playTrack(match.first);
        }
      }
    });

    try {
      final dir = await _androidStorage.invokeMethod<String>('getLibraryDir');
      final settings = await _androidStorage.invokeMapMethod<String, dynamic>('getSaveLocationSettings');
      if (!mounted) return;
      _folderCtrl.text = (dir != null && dir.isNotEmpty) ? dir : Directory.systemTemp.path;
      if (settings != null) {
        setState(() {
          _saveToPublic = settings['saveToPublic'] == true;
          _publicFolderLabel = (settings['publicLabel'] as String?) ?? 'Downloads/CALF';
          _customFolderLabel = settings['customFolderLabel'] as String?;
        });
      }
      _scanLibrary();

      final initialFile = await _androidStorage.invokeMethod<String>('getInitialFile');
      if (mounted && initialFile != null && initialFile.isNotEmpty) {
        final match = _library.where((t) => t.path == initialFile).toList();
        if (match.isNotEmpty) {
          _playTrack(match.first);
        }
      }
    } catch (e) {
      if (mounted) {
        setState(() => _status = 'Android storage init failed: $e');
      }
    }
  }

  Future<void> _importAndroidFiles() async {
    if (_pickingFolder) return;
    setState(() => _pickingFolder = true);
    try {
      final imported = await _androidStorage.invokeListMethod<String>('importCalfFiles') ?? const [];
      if (!mounted) return;
      if (imported.isEmpty) {
        setState(() => _status = 'No .calf files imported');
        return;
      }
      _scanLibrary();
      setState(() {
        _status = 'Imported ${imported.length} .calf file${imported.length == 1 ? '' : 's'}';
      });
      if (_state != PlayerState.playing) {
        final match = _library.where((t) => t.path == imported.first).toList();
        if (match.isNotEmpty) {
          _playTrack(match.first);
        }
      }
    } catch (e) {
      if (mounted) setState(() => _status = 'Import error: $e');
    } finally {
      if (mounted) setState(() => _pickingFolder = false);
    }
  }

  String _defaultLibraryDir() {
    final envRoot = Platform.environment['CALF_PROJECT_ROOT'];
    final candidates = [
      if (envRoot != null && envRoot.isNotEmpty) '$envRoot/output',
      '${Directory.current.path}/output',
      '${Directory.current.path}/../../output',
      '/home/ryan/Desktop/AI/new-gen-yt2mp3/output',
      '${Platform.environment['HOME'] ?? ''}/Music',
    ];
    for (final c in candidates) {
      if (c.isNotEmpty && Directory(c).existsSync()) {
        return Directory(c).absolute.path;
      }
    }
    return Directory.current.path;
  }

  @override
  void dispose() {
    _pollTimer?.cancel();
    _core?.dispose();
    _folderCtrl.dispose();
    _searchCtrl.dispose();
    _ytUrlCtrl.dispose();
    super.dispose();
  }

  void _pollPlayback() {
    final core = _core;
    if (core == null) return;
    final st = core.state;
    final pos = core.positionSeconds;
    final dur = core.durationSeconds;

    if (st == PlayerState.finished && _state == PlayerState.playing) {
      _nextTrack(autoAdvance: true);
      return;
    }

    if (st != _state || (pos - _position).abs() > 0.05 || (dur - _duration).abs() > 0.05) {
      setState(() {
        _state = st;
        if (!_isDraggingSeek) _position = pos;
        _duration = dur;
      });
    }
  }

  List<CalfMetadata> get _filteredLibrary {
    final q = _searchCtrl.text.trim().toLowerCase();
    final list = q.isEmpty
        ? List<CalfMetadata>.from(_library)
        : _library.where((t) {
            return t.displayTitle.toLowerCase().contains(q) ||
                t.displayArtist.toLowerCase().contains(q) ||
                t.displayAlbum.toLowerCase().contains(q) ||
                t.genre.toLowerCase().contains(q) ||
                t.filename.toLowerCase().contains(q);
          }).toList();

    int cmp(CalfMetadata a, CalfMetadata b) {
      switch (_sortField) {
        case SortField.title:
          return a.displayTitle.toLowerCase().compareTo(b.displayTitle.toLowerCase());
        case SortField.artist:
          final r = a.displayArtist.toLowerCase().compareTo(b.displayArtist.toLowerCase());
          return r != 0 ? r : a.displayTitle.toLowerCase().compareTo(b.displayTitle.toLowerCase());
        case SortField.album:
          final r = a.displayAlbum.toLowerCase().compareTo(b.displayAlbum.toLowerCase());
          return r != 0 ? r : a.track.compareTo(b.track);
        case SortField.year:
          final r = a.year.compareTo(b.year);
          return r != 0 ? r : a.displayTitle.toLowerCase().compareTo(b.displayTitle.toLowerCase());
        case SortField.track:
          final r = a.track.compareTo(b.track);
          return r != 0 ? r : a.displayTitle.toLowerCase().compareTo(b.displayTitle.toLowerCase());
        case SortField.duration:
          return a.durationSecs.compareTo(b.durationSecs);
      }
    }

    list.sort((a, b) => _sortAsc ? cmp(a, b) : cmp(b, a));
    return list;
  }

  CalfMetadata? get _currentTrack {
    if (_currentIndex < 0 || _currentIndex >= _library.length) return null;
    return _library[_currentIndex];
  }

  void _scanLibrary() {
    final core = _core;
    if (core == null) return;
    final dirPath = _folderCtrl.text.trim();
    final dir = Directory(dirPath);
    if (!dir.existsSync()) {
      setState(() {
        _library = [];
        _currentIndex = -1;
        _status = 'Folder not found: $dirPath';
      });
      return;
    }

    final found = <CalfMetadata>[];
    try {
      for (final entity in dir.listSync(recursive: true, followLinks: false)) {
        if (entity is File && entity.path.toLowerCase().endsWith('.calf')) {
          final meta = core.probeFile(entity.path);
          if (meta != null) found.add(meta);
        }
      }
    } catch (e) {
      setState(() => _status = 'Scan error: $e');
      return;
    }

    final prevPath = _currentTrack?.path;
    final preservedIdx = prevPath == null ? -1 : found.indexWhere((t) => t.path == prevPath);
    setState(() {
      _library = found;
      if (preservedIdx >= 0) {
        _currentIndex = preservedIdx;
      } else {
        _currentIndex = found.isNotEmpty ? 0 : -1;
      }
      _status = 'Found ${found.length} .calf file${found.length == 1 ? '' : 's'} in $dirPath';
    });
  }

  Future<void> _pickFolder() async {
    if (_pickingFolder) return;
    setState(() => _pickingFolder = true);
    try {
      final initial = Directory(_folderCtrl.text.trim()).existsSync()
          ? Directory(_folderCtrl.text.trim()).absolute.path
          : (Platform.environment['HOME'] ?? Directory.current.path);

      String? selected = await _pickFolderNative(initial);
      if (selected == null && mounted && _nativePickerMissing) {
        selected = await _showInAppFolderPicker(initial);
      }

      if (selected != null && selected.isNotEmpty && mounted) {
        _folderCtrl.text = selected;
        _scanLibrary();
      }
    } finally {
      if (mounted) setState(() => _pickingFolder = false);
    }
  }

  bool _nativePickerMissing = false;

  Future<String?> _pickFolderNative(String initial) async {
    _nativePickerMissing = false;
    if (Platform.isLinux) {
      final cmds = <List<String>>[
        ['zenity', '--file-selection', '--directory', '--filename=$initial/', '--title=Select CALF Library Folder'],
        ['kdialog', '--getexistingdirectory', initial, '--title', 'Select CALF Library Folder'],
      ];
      for (final cmd in cmds) {
        try {
          final res = await Process.run(cmd.first, cmd.sublist(1));
          if (res.exitCode == 0) {
            final out = (res.stdout as String).trim();
            return out.isNotEmpty ? out : null;
          }
          // User cancelled dialog (exit code 1)
          return null;
        } on ProcessException {
          continue;
        }
      }
      _nativePickerMissing = true;
      return null;
    }
    if (Platform.isMacOS) {
      try {
        final res = await Process.run('osascript', [
          '-e',
          'POSIX path of (choose folder with prompt "Select CALF Library Folder")',
        ]);
        if (res.exitCode == 0) {
          final out = (res.stdout as String).trim();
          return out.isNotEmpty ? out : null;
        }
        return null;
      } on ProcessException {
        _nativePickerMissing = true;
        return null;
      }
    }
    _nativePickerMissing = true;
    return null;
  }

  Future<String?> _showInAppFolderPicker(String initialPath) async {
    var currentDir = Directory(initialPath);
    return showDialog<String>(
      context: context,
      builder: (ctx) {
        return StatefulBuilder(
          builder: (ctx, setModalState) {
            List<Directory> subdirs = [];
            try {
              subdirs = currentDir
                  .listSync(followLinks: false)
                  .whereType<Directory>()
                  .where((d) => !d.path.split(Platform.pathSeparator).last.startsWith('.'))
                  .toList()
                ..sort((a, b) => a.path.toLowerCase().compareTo(b.path.toLowerCase()));
            } catch (_) {}

            return AlertDialog(
              title: const Text('Select Library Folder'),
              content: SizedBox(
                width: 480,
                height: 340,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        IconButton(
                          tooltip: 'Up',
                          icon: const Icon(Icons.arrow_upward),
                          onPressed: () {
                            final parent = currentDir.parent;
                            if (parent.path != currentDir.path) {
                              setModalState(() => currentDir = parent);
                            }
                          },
                        ),
                        Expanded(
                          child: Text(
                            currentDir.path,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                      ],
                    ),
                    const Divider(height: 8),
                    Expanded(
                      child: ListView.builder(
                        itemCount: subdirs.length,
                        itemBuilder: (_, i) {
                          final d = subdirs[i];
                          final name = d.path.split(Platform.pathSeparator).last;
                          return ListTile(
                            dense: true,
                            leading: const Icon(Icons.folder),
                            title: Text(name),
                            onTap: () => setModalState(() => currentDir = d),
                          );
                        },
                      ),
                    ),
                  ],
                ),
              ),
              actions: [
                TextButton(onPressed: () => Navigator.of(ctx).pop(), child: const Text('Cancel')),
                FilledButton(
                  onPressed: () => Navigator.of(ctx).pop(currentDir.path),
                  child: const Text('Select This Folder'),
                ),
              ],
            );
          },
        );
      },
    );
  }

  String? _findProjectRoot() {
    final envRoot = Platform.environment['CALF_PROJECT_ROOT'];
    final exeDir = File(Platform.resolvedExecutable).parent.path;
    final candidates = <String>[
      if (envRoot != null && envRoot.isNotEmpty) envRoot,
      Directory.current.path,
      '${Directory.current.path}/../..',
      '$exeDir/../../../../../../..',
      '/home/ryan/Desktop/AI/new-gen-yt2mp3',
    ];
    for (final c in candidates) {
      if (File('$c/app/convert_cli.py').existsSync()) {
        return Directory(c).absolute.path;
      }
    }
    return null;
  }

  String get _activeAndroidSaveLabel {
    if (_customFolderLabel != null && _customFolderLabel!.isNotEmpty) {
      return _customFolderLabel!;
    }
    return _saveToPublic ? _publicFolderLabel : 'App Library (Private)';
  }

  Future<void> _showSettingsDialog() async {
    if (!Platform.isAndroid) {
      await showDialog<void>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: const Text('Save Location Settings'),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              const Text('Converted .calf files are saved to your current library folder:'),
              const SizedBox(height: 8),
              SelectableText(_folderCtrl.text.trim()),
            ],
          ),
          actions: [
            TextButton(
              onPressed: () {
                Navigator.of(ctx).pop();
                _pickFolder();
              },
              child: const Text('Change Folder'),
            ),
            FilledButton(
              onPressed: () => Navigator.of(ctx).pop(),
              child: const Text('Done'),
            ),
          ],
        ),
      );
      return;
    }

    await showDialog<void>(
      context: context,
      builder: (ctx) {
        return StatefulBuilder(
          builder: (ctx, setModalState) {
            return AlertDialog(
              title: const Text('Save Location Settings'),
              content: SingleChildScrollView(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    SwitchListTile(
                      contentPadding: EdgeInsets.zero,
                      title: Text('Save to $_publicFolderLabel'),
                      subtitle: const Text(
                        'Also save converted .calf files to your public Downloads folder so other apps can access them.',
                      ),
                      value: _saveToPublic,
                      onChanged: (val) async {
                        await _androidStorage.invokeMethod('setSaveToPublic', {'enabled': val});
                        if (mounted) setState(() => _saveToPublic = val);
                        setModalState(() {});
                      },
                    ),
                    const Divider(),
                    ListTile(
                      contentPadding: EdgeInsets.zero,
                      leading: const Icon(Icons.folder_special),
                      title: const Text('Custom Save Folder'),
                      subtitle: Text(
                        _customFolderLabel ?? 'Not set (uses toggle above)',
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    Row(
                      children: [
                        OutlinedButton.icon(
                          onPressed: () async {
                            try {
                              final res = await _androidStorage.invokeMapMethod<String, dynamic>('pickCustomSaveFolder');
                              if (res != null && mounted) {
                                setState(() {
                                  _customFolderLabel = res['customFolderLabel'] as String?;
                                });
                                setModalState(() {});
                              }
                            } catch (e) {
                              if (mounted) setState(() => _status = 'Folder picker error: $e');
                            }
                          },
                          icon: const Icon(Icons.folder_open, size: 18),
                          label: const Text('Choose Folder'),
                        ),
                        if (_customFolderLabel != null) ...[
                          const SizedBox(width: 8),
                          TextButton(
                            onPressed: () async {
                              await _androidStorage.invokeMethod('clearCustomSaveFolder');
                              if (mounted) setState(() => _customFolderLabel = null);
                              setModalState(() {});
                            },
                            child: const Text('Clear'),
                          ),
                        ],
                      ],
                    ),
                    const SizedBox(height: 12),
                    Text(
                      'Active export target: $_activeAndroidSaveLabel',
                      style: Theme.of(ctx).textTheme.bodySmall,
                    ),
                    const SizedBox(height: 4),
                    Text(
                      'App library: ${_folderCtrl.text}',
                      style: Theme.of(ctx).textTheme.bodySmall,
                    ),
                  ],
                ),
              ),
              actions: [
                FilledButton(
                  onPressed: () => Navigator.of(ctx).pop(),
                  child: const Text('Done'),
                ),
              ],
            );
          },
        );
      },
    );
  }

  String _sanitizeFilename(String raw) {
    final cleaned = raw
        .replaceAll(RegExp(r'[<>:"/\\|?*\x00-\x1F]'), ' ')
        .replaceAll(RegExp(r'\s+'), ' ')
        .trim();
    if (cleaned.isEmpty) return 'track_${DateTime.now().millisecondsSinceEpoch}';
    return cleaned.length > 96 ? cleaned.substring(0, 96).trim() : cleaned;
  }

  Future<void> _convertYoutubeAndroid(String url) async {
    final yt = YoutubeExplode();
    File? tmpMedia;
    File? tmpWav;
    try {
      setState(() {
        _converting = true;
        _status = 'Fetching YouTube video info…';
      });

      final video = await yt.videos.get(url);
      final manifest = await yt.videos.streamsClient.getManifest(video.id);
      final audioStreams = manifest.audioOnly.toList();
      if (audioStreams.isEmpty) {
        if (mounted) setState(() => _status = 'Convert error: No audio stream available for this video.');
        return;
      }

      // Prefer MP4/M4A (AAC) for fast hardware MediaCodec decoding on Android, else highest bitrate audio.
      final mp4Streams = audioStreams.where((s) => s.container.name.toLowerCase() == 'mp4').toList()
        ..sort((a, b) => b.bitrate.bitsPerSecond.compareTo(a.bitrate.bitsPerSecond));
      audioStreams.sort((a, b) => b.bitrate.bitsPerSecond.compareTo(a.bitrate.bitsPerSecond));
      final chosen = mp4Streams.isNotEmpty ? mp4Streams.first : audioStreams.first;

      final cacheDir = await _androidStorage.invokeMethod<String>('getCacheDir') ?? Directory.systemTemp.path;
      final stamp = DateTime.now().millisecondsSinceEpoch;
      final ext = chosen.container.name.toLowerCase();
      tmpMedia = File('$cacheDir/yt_$stamp.$ext');
      tmpWav = File('$cacheDir/yt_$stamp.wav');

      final totalBytes = chosen.size.totalBytes;
      var downloaded = 0;
      var lastPct = -1;
      if (mounted) setState(() => _status = 'Downloading "${video.title}"…');

      final sink = tmpMedia.openWrite();
      try {
        await for (final chunk in yt.videos.streamsClient.get(chosen)) {
          sink.add(chunk);
          downloaded += chunk.length;
          if (totalBytes > 0) {
            final pct = ((downloaded * 100) ~/ totalBytes).clamp(0, 100);
            if (pct != lastPct && (pct % 5 == 0 || pct == 100)) {
              lastPct = pct;
              if (mounted) setState(() => _status = 'Downloading audio… $pct%');
            }
          }
        }
        await sink.flush();
      } finally {
        await sink.close();
      }

      if (mounted) setState(() => _status = 'Decoding audio on device…');
      await _androidStorage.invokeMethod<Map<dynamic, dynamic>>('decodeAudioToWav', {
        'inputPath': tmpMedia.path,
        'outputWavPath': tmpWav.path,
      });

      final libDir = _folderCtrl.text.trim();
      final baseName = _sanitizeFilename(video.title);
      final filename = '$baseName.calf';
      final outPath = '$libDir/$filename';
      final profile = _ytProfile;
      final title = video.title;
      final artist = video.author;
      final year = video.uploadDate?.year ?? 0;

      if (mounted) setState(() => _status = 'Encoding .calf ($profile)…');
      final encWavPath = tmpWav.path;
      final encRes = await Isolate.run(
        () => CalfCore.encodeWavFile(
          wavPath: encWavPath,
          outPath: outPath,
          profile: profile,
          title: title,
          artist: artist,
          album: 'YouTube',
          year: year,
        ),
      );

      if (encRes['ok'] != true) {
        final err = encRes['error']?.toString() ?? 'Unknown encode error';
        if (mounted) setState(() => _status = 'Encode error: $err');
        return;
      }

      String? exportedTo;
      if (_saveToPublic || (_customFolderLabel != null && _customFolderLabel!.isNotEmpty)) {
        if (mounted) setState(() => _status = 'Saving to $_activeAndroidSaveLabel…');
        try {
          exportedTo = await _androidStorage.invokeMethod<String>('exportToSavedLocation', {
            'sourcePath': outPath,
            'filename': filename,
          });
        } catch (e) {
          exportedTo = null;
          if (mounted) setState(() => _status = 'Saved to library (public export failed: $e)');
        }
      }

      if (!mounted) return;
      _ytUrlCtrl.clear();
      _scanLibrary();

      final match = _library.where((t) => t.path == outPath || t.filename == filename).toList();
      if (match.isNotEmpty) {
        _playTrack(match.first);
      }

      final kbps = (encRes['bitrate_kbps'] as num?)?.toDouble() ?? 0.0;
      final savedPct = kbps > 0 ? ((1.0 - (kbps / 128.0)) * 100.0) : 0.0;
      final whereNote = exportedTo != null ? ' · saved to $exportedTo' : '';
      setState(() {
        _status =
            'Converted: $filename · ${kbps.toStringAsFixed(1)} kbps (${savedPct >= 0 ? '-' : '+'}${savedPct.abs().toStringAsFixed(1)}% vs 128k MP3)$whereNote';
      });
    } catch (e) {
      if (mounted) setState(() => _status = 'Convert error: $e');
    } finally {
      yt.close();
      try {
        if (tmpMedia != null && tmpMedia.existsSync()) tmpMedia.deleteSync();
      } catch (_) {}
      try {
        if (tmpWav != null && tmpWav.existsSync()) tmpWav.deleteSync();
      } catch (_) {}
      if (mounted) setState(() => _converting = false);
    }
  }

  Future<void> _convertYoutube() async {
    if (_converting) return;
    final url = _ytUrlCtrl.text.trim();
    if (url.isEmpty) {
      setState(() => _status = 'Paste a YouTube URL first.');
      return;
    }
    if (Platform.isAndroid) {
      await _convertYoutubeAndroid(url);
      return;
    }
    final root = _findProjectRoot();
    if (root == null) {
      setState(() => _status = 'Could not locate app/convert_cli.py (set CALF_PROJECT_ROOT).');
      return;
    }
    final outDir = _folderCtrl.text.trim();
    if (outDir.isEmpty) {
      setState(() => _status = 'Select a library folder first.');
      return;
    }

    setState(() {
      _converting = true;
      _status = 'Downloading & converting YouTube audio ($_ytProfile${_alsoMp3 ? ' + MP3' : ''})...';
    });

    try {
      final args = <String>[
        'run',
        '--project',
        root,
        'python',
        '$root/app/convert_cli.py',
        '--url',
        url,
        '--profile',
        _ytProfile,
        '--output-dir',
        outDir,
        if (_alsoMp3) '--also-mp3',
      ];
      final res = await Process.run('uv', args, workingDirectory: root);
      final stdoutStr = (res.stdout as String).trim();
      final stderrStr = (res.stderr as String).trim();

      Map<String, dynamic>? payload;
      if (stdoutStr.isNotEmpty) {
        final lines = stdoutStr.split('\n').where((l) => l.trim().isNotEmpty).toList();
        if (lines.isNotEmpty) {
          try {
            payload = jsonDecode(lines.last) as Map<String, dynamic>;
          } catch (_) {}
        }
      }

      if (res.exitCode != 0 || payload == null || payload['ok'] != true) {
        final err = payload?['error']?.toString() ??
            (stderrStr.isNotEmpty ? stderrStr.split('\n').last : 'Conversion failed (exit ${res.exitCode})');
        if (mounted) setState(() => _status = 'Convert error: $err');
        return;
      }

      final r = payload['result'] as Map<String, dynamic>;
      final savedPath = (r['saved_path'] as String?) ?? '';
      final kbps = (r['calf_kbps'] as num?)?.toDouble() ?? 0.0;
      final savedPct = (r['savings_vs_mp3_128_pct'] as num?)?.toDouble() ?? 0.0;
      final mp3Note = r['mp3_path'] != null ? ' + MP3' : '';

      if (!mounted) return;
      _ytUrlCtrl.clear();
      _scanLibrary();

      final savedFilename = (r['filename'] as String?) ?? '';
      String canonicalSaved = savedPath;
      try {
        if (savedPath.isNotEmpty && File(savedPath).existsSync()) {
          canonicalSaved = File(savedPath).resolveSymbolicLinksSync();
        }
      } catch (_) {}
      final match = _library.where((t) {
        if (t.path == savedPath || t.path == canonicalSaved) return true;
        try {
          if (File(t.path).resolveSymbolicLinksSync() == canonicalSaved) return true;
        } catch (_) {}
        return savedFilename.isNotEmpty && t.filename == savedFilename;
      }).toList();
      if (match.isNotEmpty) {
        _playTrack(match.first);
      }
      setState(() {
        _status =
            'Converted: ${r['filename']}$mp3Note · ${kbps.toStringAsFixed(1)} kbps (-${savedPct.toStringAsFixed(1)}% vs 128k MP3)';
      });
    } on ProcessException catch (e) {
      if (mounted) setState(() => _status = 'Failed to run uv: ${e.message}');
    } catch (e) {
      if (mounted) setState(() => _status = 'Convert error: $e');
    } finally {
      if (mounted) setState(() => _converting = false);
    }
  }

  void _playTrack(CalfMetadata track) {
    final core = _core;
    if (core == null) return;
    final idx = _library.indexWhere((t) => t.path == track.path);
    if (!core.load(track.path)) {
      setState(() => _status = 'Load failed: ${core.lastError}');
      return;
    }
    core.setVolume(_volume);
    if (!core.play()) {
      setState(() => _status = 'Playback failed: ${core.lastError}');
      return;
    }
    setState(() {
      _currentIndex = idx;
      _state = PlayerState.playing;
      _position = 0.0;
      _duration = core.durationSeconds;
      _status = 'Playing: ${track.displayTitle}';
    });
  }

  void _togglePlayPause() {
    final core = _core;
    if (core == null) return;
    if (_state == PlayerState.playing) {
      core.pause();
      setState(() {
        _state = PlayerState.paused;
        _status = 'Paused';
      });
    } else if (_state == PlayerState.paused) {
      if (core.play()) {
        setState(() {
          _state = PlayerState.playing;
          _status = 'Playing: ${_currentTrack?.displayTitle ?? ''}';
        });
      } else {
        setState(() => _status = 'Playback failed: ${core.lastError}');
      }
    } else {
      final list = _filteredLibrary;
      if (_currentTrack != null) {
        _playTrack(_currentTrack!);
      } else if (list.isNotEmpty) {
        _playTrack(list.first);
      }
    }
  }

  void _stop() {
    _core?.stop();
    setState(() {
      _state = PlayerState.stopped;
      _position = 0.0;
      _status = 'Stopped';
    });
  }

  void _nextTrack({bool autoAdvance = false}) {
    final list = _filteredLibrary;
    if (list.isEmpty) {
      if (autoAdvance) _stop();
      return;
    }
    final cur = _currentTrack;
    final idx = cur == null ? -1 : list.indexWhere((t) => t.path == cur.path);
    if (idx + 1 < list.length) {
      _playTrack(list[idx + 1]);
    } else if (!autoAdvance) {
      _playTrack(list.first);
    } else {
      _stop();
    }
  }

  void _prevTrack() {
    final list = _filteredLibrary;
    if (list.isEmpty) return;
    if (_position > 3.0) {
      _core?.seek(0.0);
      setState(() => _position = 0.0);
      return;
    }
    final cur = _currentTrack;
    final idx = cur == null ? 0 : list.indexWhere((t) => t.path == cur.path);
    final prevIdx = idx > 0 ? idx - 1 : list.length - 1;
    _playTrack(list[prevIdx]);
  }

  String _fmtTime(double secs) {
    if (secs.isNaN || secs.isInfinite || secs < 0) return '0:00';
    final total = secs.floor();
    final m = total ~/ 60;
    final s = total % 60;
    return '$m:${s.toString().padLeft(2, '0')}';
  }

  String _fmtBytes(int b) {
    if (b < 1024) return '$b B';
    if (b < 1024 * 1024) return '${(b / 1024).toStringAsFixed(1)} KB';
    return '${(b / (1024 * 1024)).toStringAsFixed(2)} MB';
  }

  @override
  Widget build(BuildContext context) {
    final tracks = _filteredLibrary;
    final cur = _currentTrack;

    return Scaffold(
      appBar: AppBar(
        title: const Text('CALF Player'),
        actions: [
          DropdownButtonHideUnderline(
            child: DropdownButton<SortField>(
              value: _sortField,
              onChanged: (v) {
                if (v != null) setState(() => _sortField = v);
              },
              items: const [
                DropdownMenuItem(value: SortField.title, child: Text('Sort: Title')),
                DropdownMenuItem(value: SortField.artist, child: Text('Sort: Artist')),
                DropdownMenuItem(value: SortField.album, child: Text('Sort: Album')),
                DropdownMenuItem(value: SortField.year, child: Text('Sort: Year')),
                DropdownMenuItem(value: SortField.track, child: Text('Sort: Track #')),
                DropdownMenuItem(value: SortField.duration, child: Text('Sort: Duration')),
              ],
            ),
          ),
          IconButton(
            tooltip: _sortAsc ? 'Ascending' : 'Descending',
            icon: Icon(_sortAsc ? Icons.arrow_upward : Icons.arrow_downward),
            onPressed: () => setState(() => _sortAsc = !_sortAsc),
          ),
          IconButton(
            tooltip: 'Save location settings',
            icon: const Icon(Icons.settings),
            onPressed: _showSettingsDialog,
          ),
          const SizedBox(width: 4),
        ],
      ),
      body: Column(
        children: [
          if (_initError != null)
            MaterialBanner(
              content: Text(_initError!),
              actions: [
                TextButton(onPressed: () => setState(() => _initError = null), child: const Text('Dismiss')),
              ],
            ),
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 12, 16, 8),
            child: Platform.isAndroid
                ? Row(
                    children: [
                      Expanded(
                        child: TextField(
                          controller: _searchCtrl,
                          decoration: const InputDecoration(
                            labelText: 'Filter library',
                            prefixIcon: Icon(Icons.search, size: 18),
                            isDense: true,
                            border: OutlineInputBorder(),
                          ),
                          onChanged: (_) => setState(() {}),
                        ),
                      ),
                      const SizedBox(width: 8),
                      FilledButton.icon(
                        onPressed: _pickingFolder ? null : _importAndroidFiles,
                        icon: const Icon(Icons.add, size: 18),
                        label: const Text('Import'),
                      ),
                      const SizedBox(width: 4),
                      IconButton(
                        tooltip: 'Rescan library',
                        onPressed: _scanLibrary,
                        icon: const Icon(Icons.refresh),
                      ),
                    ],
                  )
                : Row(
                    children: [
                      Expanded(
                        flex: 3,
                        child: TextField(
                          controller: _folderCtrl,
                          decoration: const InputDecoration(
                            labelText: 'Library Folder',
                            isDense: true,
                            border: OutlineInputBorder(),
                          ),
                          onSubmitted: (_) => _scanLibrary(),
                        ),
                      ),
                      const SizedBox(width: 8),
                      OutlinedButton.icon(
                        onPressed: _pickingFolder ? null : _pickFolder,
                        icon: const Icon(Icons.folder_open, size: 18),
                        label: const Text('Browse'),
                      ),
                      const SizedBox(width: 8),
                      FilledButton.icon(
                        onPressed: _scanLibrary,
                        icon: const Icon(Icons.refresh, size: 18),
                        label: const Text('Scan'),
                      ),
                      const SizedBox(width: 12),
                      Expanded(
                        flex: 2,
                        child: TextField(
                          controller: _searchCtrl,
                          decoration: const InputDecoration(
                            labelText: 'Filter library',
                            prefixIcon: Icon(Icons.search, size: 18),
                            isDense: true,
                            border: OutlineInputBorder(),
                          ),
                          onChanged: (_) => setState(() {}),
                        ),
                      ),
                    ],
                  ),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 6),
            child: Platform.isAndroid
                ? Column(
                    children: [
                      TextField(
                        controller: _ytUrlCtrl,
                        enabled: !_converting,
                        decoration: const InputDecoration(
                          labelText: 'YouTube URL → .calf',
                          hintText: 'https://youtu.be/...',
                          prefixIcon: Icon(Icons.download, size: 18),
                          isDense: true,
                          border: OutlineInputBorder(),
                        ),
                        onSubmitted: (_) => _convertYoutube(),
                      ),
                      const SizedBox(height: 6),
                      Row(
                        children: [
                          DropdownButtonHideUnderline(
                            child: DropdownButton<String>(
                              value: _ytProfile,
                              onChanged: _converting
                                  ? null
                                  : (v) {
                                      if (v != null) setState(() => _ytProfile = v);
                                    },
                              items: const [
                                DropdownMenuItem(value: 'ultra', child: Text('Ultra')),
                                DropdownMenuItem(value: 'balanced', child: Text('Balanced')),
                                DropdownMenuItem(value: 'studio', child: Text('Studio')),
                              ],
                            ),
                          ),
                          const SizedBox(width: 8),
                          Expanded(
                            child: InkWell(
                              onTap: _showSettingsDialog,
                              borderRadius: BorderRadius.circular(8),
                              child: Padding(
                                padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 4),
                                child: Row(
                                  children: [
                                    const Icon(Icons.save_alt, size: 16),
                                    const SizedBox(width: 4),
                                    Expanded(
                                      child: Text(
                                        _activeAndroidSaveLabel,
                                        style: Theme.of(context).textTheme.bodySmall,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                          ),
                          const SizedBox(width: 8),
                          FilledButton.icon(
                            onPressed: _converting ? null : _convertYoutube,
                            icon: _converting
                                ? const SizedBox(
                                    width: 14,
                                    height: 14,
                                    child: CircularProgressIndicator(strokeWidth: 2),
                                  )
                                : const Icon(Icons.music_note, size: 18),
                            label: Text(_converting ? 'Working…' : 'Convert'),
                          ),
                        ],
                      ),
                    ],
                  )
                : Row(
                    children: [
                      Expanded(
                        child: TextField(
                          controller: _ytUrlCtrl,
                          enabled: !_converting,
                          decoration: const InputDecoration(
                            labelText: 'YouTube URL → .calf',
                            hintText: 'https://www.youtube.com/watch?v=...',
                            prefixIcon: Icon(Icons.download, size: 18),
                            isDense: true,
                            border: OutlineInputBorder(),
                          ),
                          onSubmitted: (_) => _convertYoutube(),
                        ),
                      ),
                      const SizedBox(width: 8),
                      DropdownButtonHideUnderline(
                        child: DropdownButton<String>(
                          value: _ytProfile,
                          onChanged: _converting
                              ? null
                              : (v) {
                                  if (v != null) setState(() => _ytProfile = v);
                                },
                          items: const [
                            DropdownMenuItem(value: 'ultra', child: Text('Ultra')),
                            DropdownMenuItem(value: 'balanced', child: Text('Balanced')),
                            DropdownMenuItem(value: 'studio', child: Text('Studio')),
                          ],
                        ),
                      ),
                      const SizedBox(width: 8),
                      FilterChip(
                        label: const Text('+ MP3'),
                        selected: _alsoMp3,
                        onSelected: _converting ? null : (v) => setState(() => _alsoMp3 = v),
                      ),
                      const SizedBox(width: 8),
                      FilledButton.icon(
                        onPressed: _converting ? null : _convertYoutube,
                        icon: _converting
                            ? const SizedBox(
                                width: 14,
                                height: 14,
                                child: CircularProgressIndicator(strokeWidth: 2),
                              )
                            : const Icon(Icons.music_note, size: 18),
                        label: Text(_converting ? 'Converting…' : 'Convert'),
                      ),
                    ],
                  ),
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 2),
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    _status,
                    style: Theme.of(context).textTheme.bodySmall,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
              ],
            ),
          ),
          const Divider(height: 12),
          Expanded(
            child: tracks.isEmpty
                ? Center(
                    child: Padding(
                      padding: const EdgeInsets.all(24),
                      child: Text(
                        Platform.isAndroid
                            ? 'No .calf files yet. Tap Import to add .calf tracks from your device.'
                            : 'No .calf files found. Scan a folder containing .calf audio.',
                        textAlign: TextAlign.center,
                      ),
                    ),
                  )
                : ListView.builder(
                    itemCount: tracks.length,
                    itemBuilder: (context, index) {
                      final t = tracks[index];
                      final isSelected = cur != null && cur.path == t.path;
                      return ListTile(
                        selected: isSelected,
                        leading: Icon(
                          isSelected && _state == PlayerState.playing
                              ? Icons.equalizer
                              : Icons.audiotrack,
                        ),
                        title: Text(t.displayTitle, maxLines: 1, overflow: TextOverflow.ellipsis),
                        subtitle: Text(
                          '${t.displayArtist} · ${t.displayAlbum}'
                          '${t.year > 0 ? ' (${t.year})' : ''}'
                          ' · ${t.bitrateKbps.toStringAsFixed(1)} kbps · ${t.profile} · ${_fmtBytes(t.fileBytes)}',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        trailing: Text(_fmtTime(t.durationSecs)),
                        onTap: () => _playTrack(t),
                      );
                    },
                  ),
          ),
          const Divider(height: 1),
          // Transport bar
          Container(
            padding: const EdgeInsets.fromLTRB(16, 10, 16, 14),
            color: Theme.of(context).colorScheme.surfaceContainerLow,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            cur?.displayTitle ?? 'No track selected',
                            style: Theme.of(context).textTheme.titleSmall,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                          Text(
                            cur != null
                                ? '${cur.displayArtist} — ${cur.displayAlbum}'
                                : 'Select a track from the library',
                            style: Theme.of(context).textTheme.bodySmall,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ],
                      ),
                    ),
                    Text('${_fmtTime(_isDraggingSeek ? _dragSeekValue : _position)} / ${_fmtTime(_duration)}'),
                  ],
                ),
                Slider(
                  value: (_isDraggingSeek ? _dragSeekValue : _position).clamp(0.0, _duration > 0 ? _duration : 1.0),
                  max: _duration > 0 ? _duration : 1.0,
                  onChangeStart: (v) => setState(() {
                    _isDraggingSeek = true;
                    _dragSeekValue = v;
                  }),
                  onChanged: (v) => setState(() => _dragSeekValue = v),
                  onChangeEnd: (v) {
                    _core?.seek(v);
                    setState(() {
                      _isDraggingSeek = false;
                      _position = v;
                    });
                  },
                ),
                LayoutBuilder(
                  builder: (context, constraints) {
                    final compact = constraints.maxWidth < 460;
                    final controls = Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        IconButton(
                          tooltip: 'Previous',
                          onPressed: _prevTrack,
                          icon: const Icon(Icons.skip_previous),
                        ),
                        IconButton.filled(
                          tooltip: _state == PlayerState.playing ? 'Pause' : 'Play',
                          onPressed: _togglePlayPause,
                          icon: Icon(_state == PlayerState.playing ? Icons.pause : Icons.play_arrow),
                        ),
                        IconButton(
                          tooltip: 'Stop',
                          onPressed: _stop,
                          icon: const Icon(Icons.stop),
                        ),
                        IconButton(
                          tooltip: 'Next',
                          onPressed: () => _nextTrack(),
                          icon: const Icon(Icons.skip_next),
                        ),
                      ],
                    );
                    final volumeSlider = SizedBox(
                      width: compact ? 110 : 140,
                      child: Row(
                        children: [
                          const Icon(Icons.volume_up, size: 18),
                          Expanded(
                            child: Slider(
                              value: _volume,
                              min: 0.0,
                              max: 1.5,
                              onChanged: (v) {
                                setState(() => _volume = v);
                                _core?.setVolume(v);
                              },
                            ),
                          ),
                        ],
                      ),
                    );
                    return Row(
                      mainAxisAlignment: compact ? MainAxisAlignment.spaceBetween : MainAxisAlignment.spaceBetween,
                      children: [
                        if (!compact) const SizedBox(width: 140),
                        controls,
                        volumeSlider,
                      ],
                    );
                  },
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
