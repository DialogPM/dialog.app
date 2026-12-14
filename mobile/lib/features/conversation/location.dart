// Maps (flutter_map): the small map of location bubbles and the location picker.
//
// Tiles never come from a third-party tile server: they come through our own server
// (GET /v1/tiles/..., docs/API.md "Map tiles"), fetched by the core (map_tile) anonymously, so
// the tile server sees only our server, and our server sees the tiles, not the account. The
// small map of a location message asks only for the four tiles around the point
// (`bubbleBlock`): "somewhere in these ~2 km", not the point.

import 'dart:async';
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_map/flutter_map.dart';
import 'package:geolocator/geolocator.dart';
import 'package:latlong2/latlong.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';
import 'live_location.dart' show showLiveLocationSheet;

/// Zoom of the small map of a location message.
const bubbleZoom = 15;
const _maxZoom = 19.0;

Future<MapInfo>? _info;

/// What our server says about its tiles (asked once per run, again after a failure).
Future<MapInfo> mapInfo() => _info ??= backend.mapInfo().catchError((Object _) {
      _info = null;
      return const MapInfo(available: false, maxZoom: 0, attribution: '');
    });

/// Tiles from the core (our server), cached in memory by Flutter's image cache.
class ServerTileProvider extends TileProvider {
  ServerTileProvider();

  @override
  ImageProvider getImage(TileCoordinates coordinates, TileLayer options) => _ServerTile(coordinates.z, coordinates.x, coordinates.y);
}

@immutable
class _ServerTile extends ImageProvider<_ServerTile> {
  const _ServerTile(this.z, this.x, this.y);
  final int z, x, y;

  @override
  Future<_ServerTile> obtainKey(ImageConfiguration configuration) => SynchronousFuture(this);

  @override
  ImageStreamCompleter loadImage(_ServerTile key, ImageDecoderCallback decode) => OneFrameImageStreamCompleter(_load(decode));

  Future<ImageInfo> _load(ImageDecoderCallback decode) async {
    final n = 1 << z;
    final bytes = await backend.mapTile(z, ((x % n) + n) % n, y);
    final codec = await decode(await ui.ImmutableBuffer.fromUint8List(bytes));
    final frame = await codec.getNextFrame();
    return ImageInfo(image: frame.image);
  }

  @override
  bool operator ==(Object other) => other is _ServerTile && other.z == z && other.x == x && other.y == y;

  @override
  int get hashCode => Object.hash(z, x, y);
}

/// The tile layer of every map of the app.
TileLayer serverTiles(MapInfo info, {LatLngBounds? bounds, bool buffer = true}) => TileLayer(
      tileProvider: ServerTileProvider(),
      maxNativeZoom: info.maxZoom.clamp(0, _maxZoom.toInt()),
      maxZoom: _maxZoom,
      tileBounds: bounds,
      panBuffer: buffer ? 1 : 0,
      keepBuffer: buffer ? 2 : 0,
    );

/// Web Mercator pixel of a point at [zoom] (256-pixel tiles).
math.Point<double> _project(LatLng p, int zoom) {
  final scale = 256.0 * (1 << zoom);
  final lat = p.latitude.clamp(-85.051128, 85.051128) * math.pi / 180;
  final x = (p.longitude + 180) / 360 * scale;
  final y = (1 - math.log(math.tan(lat) + 1 / math.cos(lat)) / math.pi) / 2 * scale;
  return math.Point(x, y);
}

LatLng _unproject(math.Point<double> p, int zoom) {
  final scale = 256.0 * (1 << zoom);
  final lng = p.x / scale * 360 - 180;
  final n = math.pi - 2 * math.pi * p.y / scale;
  final lat = 180 / math.pi * math.atan(0.5 * (math.exp(n) - math.exp(-n)));
  return LatLng(lat, lng);
}

/// Where the small map of a location message looks: inside the 2x2 block of zoom-15 tiles that
/// makes up the zoom-14 tile of the point, as close to centred on the point as the block allows
/// for a [width] x [height] view. Only that block's tiles are asked for.
({LatLng center, LatLngBounds bounds}) bubbleBlock(LatLng point, double width, double height) {
  final p = _project(point, bubbleZoom);
  final bx = (p.x / 512).floor() * 512.0;
  final by = (p.y / 512).floor() * 512.0;
  double clamp(double v, double lo, double hi) => lo > hi ? (lo + hi) / 2 : v.clamp(lo, hi);
  final cx = clamp(p.x, bx + width / 2, bx + 512 - width / 2);
  final cy = clamp(p.y, by + height / 2, by + 512 - height / 2);
  // A pixel inside the block on each side, so that no neighbouring tile is asked for.
  final nw = _unproject(math.Point(bx + 1, by + 1), bubbleZoom);
  final se = _unproject(math.Point(bx + 511, by + 511), bubbleZoom);
  return (center: _unproject(math.Point(cx, cy), bubbleZoom), bounds: LatLngBounds(nw, se));
}

/// The design's pin: a white disc with the "mappin" icon.
class MapPin extends StatelessWidget {
  const MapPin({super.key});

  @override
  Widget build(BuildContext context) => Container(
    width: 40,
    height: 40,
    decoration: BoxDecoration(
      color: context.tk.pane,
      shape: BoxShape.circle,
      boxShadow: const [BoxShadow(color: Color.fromRGBO(0, 0, 0, .15), blurRadius: 12, offset: Offset(0, 4))],
    ),
    child: const Center(child: AppIcon('mappin', size: 22, color: Color(0xFFE24B3B))),
  );
}

/// Grid background shown under the tiles (--map-bg).
class _MapGrid extends CustomPainter {
  const _MapGrid(this.base);
  final Color base;

  @override
  void paint(Canvas canvas, Size size) {
    canvas.drawRect(Offset.zero & size, Paint()..color = base);
    final p = Paint()
      ..color = const Color.fromRGBO(128, 128, 128, .16)
      ..strokeWidth = 1;
    for (double x = 21.5; x < size.width; x += 22) {
      canvas.drawLine(Offset(x, 0), Offset(x, size.height), p);
    }
    for (double y = 21.5; y < size.height; y += 22) {
      canvas.drawLine(Offset(0, y), Offset(size.width, y), p);
    }
  }

  @override
  bool shouldRepaint(_MapGrid old) => old.base != base;
}

/// Small, non-interactive map for a location bubble.
class LocationMap extends StatelessWidget {
  const LocationMap({super.key, required this.lat, required this.lng});
  final double lat;
  final double lng;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final point = LatLng(lat, lng);
    return CustomPaint(
      painter: _MapGrid(t.mapBg),
      child: FutureBuilder<MapInfo>(
        future: mapInfo(),
        builder: (context, snap) {
          final info = snap.data;
          if (info == null) return const SizedBox.expand();
          if (!info.available) {
            return Center(child: Text(context.t('location.mapUnavailable'), style: ts(13, color: t.muted)));
          }
          return LayoutBuilder(builder: (context, box) {
            final view = bubbleBlock(point, box.maxWidth, box.maxHeight);
            return FlutterMap(
              // A new block (the point moved out of it): a new map.
              key: ValueKey('${view.bounds.north.toStringAsFixed(6)},${view.bounds.west.toStringAsFixed(6)}'),
              options: MapOptions(
                initialCenter: view.center,
                initialZoom: bubbleZoom.toDouble(),
                interactionOptions: const InteractionOptions(flags: InteractiveFlag.none),
                backgroundColor: Colors.transparent,
              ),
              children: [
                serverTiles(info, bounds: view.bounds, buffer: false),
                MarkerLayer(markers: [Marker(point: point, width: 40, height: 40, child: const MapPin())]),
                SimpleAttributionWidget(source: Text(info.attribution, style: const TextStyle(fontSize: 9))),
              ],
            );
          });
        },
      ),
    );
  }
}

Future<LatLng?> currentPosition() async {
  try {
    if (!await Geolocator.isLocationServiceEnabled()) return null;
    var perm = await Geolocator.checkPermission();
    if (perm == LocationPermission.denied) perm = await Geolocator.requestPermission();
    if (perm == LocationPermission.denied || perm == LocationPermission.deniedForever) return null;
    final pos = await Geolocator.getCurrentPosition(
      locationSettings: const LocationSettings(accuracy: LocationAccuracy.high, timeLimit: Duration(seconds: 10)),
    );
    return LatLng(pos.latitude, pos.longitude);
  } catch (_) {
    return null;
  }
}

class LocationPickerPage extends StatefulWidget {
  const LocationPickerPage({super.key, required this.conversationId});
  final String conversationId;

  @override
  State<LocationPickerPage> createState() => _LocationPickerPageState();
}

class _LocationPickerPageState extends State<LocationPickerPage> {
  final _map = MapController();
  final _name = TextEditingController();
  LatLng? _point;
  bool _locating = false;
  bool _sending = false;
  String? _geoError;
  // Tiles come through our server, which learns the area (not the account): the map is loaded
  // only when asked. "Use my location" works without it.
  bool _showMap = false;
  MapInfo? _info;

  @override
  void initState() {
    super.initState();
    mapInfo().then((i) {
      if (mounted) setState(() => _info = i);
    });
    // Try the current position once when the picker opens.
    currentPosition().then((p) {
      if (!mounted || p == null) return;
      setState(() => _point ??= p);
      if (_showMap) _map.move(p, 15);
    });
  }

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  Future<void> _locate() async {
    setState(() {
      _locating = true;
      _geoError = null;
    });
    final p = await currentPosition();
    if (!mounted) return;
    setState(() {
      _locating = false;
      if (p == null) {
        _geoError = context.t('location.unavailable');
      } else {
        _point = p;
      }
    });
    if (p != null && _showMap) _map.move(p, 15);
  }

  Future<void> _send() async {
    final p = _point;
    if (p == null) return;
    setState(() => _sending = true);
    final name = _name.text.trim();
    await sendMessage(
      conversationId: widget.conversationId,
      location: Location(lat: p.latitude, lng: p.longitude, name: name.isEmpty ? null : name),
    );
    if (mounted) Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final p = _point;
    return PaneScaffold(
      header: PaneHeader(title: context.t('location.title')),
      body: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 12, 16, 10),
            child: Text(context.t('mobile.locationHint'), style: ts(13, color: t.muted, height: 1.45)),
          ),
          Expanded(
            child: !_showMap
                ? CustomPaint(
                    painter: _MapGrid(t.mapBg),
                    child: Center(
                      child: Padding(
                        padding: const EdgeInsets.all(24),
                        child: Column(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            AppIcon('mappin', size: 26, color: t.muted),
                            const SizedBox(height: 10),
                            Text(
                              context.t('mobile.mapPrivacyHint'),
                              textAlign: TextAlign.center,
                              style: ts(13, color: t.muted, height: 1.45),
                            ),
                            const SizedBox(height: 14),
                            Btn(
                              label: context.t('location.showMap'),
                              kind: BtnKind.secondary,
                              height: 42,
                              expand: false,
                              onPressed: () => setState(() => _showMap = true),
                            ),
                          ],
                        ),
                      ),
                    ),
                  )
                : CustomPaint(
                    painter: _MapGrid(t.mapBg),
                    child: FlutterMap(
                      mapController: _map,
                      options: MapOptions(
                        initialCenter: p ?? const LatLng(48.2, 12.5),
                        initialZoom: p == null ? 4 : 15,
                        backgroundColor: Colors.transparent,
                        onTap: (_, ll) => setState(() => _point = ll),
                      ),
                      children: [
                        if (_info != null && _info!.available) serverTiles(_info!),
                        if (p != null)
                          MarkerLayer(
                            markers: [Marker(point: p, width: 40, height: 40, child: const MapPin())],
                          ),
                        if (_info != null && _info!.available)
                          RichAttributionWidget(attributions: [TextSourceAttribution(_info!.attribution)]),
                      ],
                    ),
                  ),
          ),
          Padding(
            padding: EdgeInsets.fromLTRB(16, 12, 16, 12 + MediaQuery.of(context).padding.bottom),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Btn(label: context.t('location.useCurrent'), icon: 'locate', kind: BtnKind.soft, height: 44, busy: _locating, onPressed: _locate),
                const SizedBox(height: 8),
                Btn(
                  label: context.t('mobile.liveShare'),
                  icon: 'clock',
                  kind: BtnKind.soft,
                  height: 44,
                  onPressed: () async {
                    final nav = Navigator.of(context);
                    if (await showLiveLocationSheet(context, widget.conversationId) && mounted) nav.pop();
                  },
                ),
                if (_geoError != null) ...[const SizedBox(height: 8), Text(_geoError!, style: ts(13, color: t.sysFg))],
                const SizedBox(height: 12),
                AppField(controller: _name, label: context.t('location.name'), hint: context.t('location.namePlaceholder'), maxLength: 80),
                const SizedBox(height: 12),
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        p != null ? '${p.latitude.toStringAsFixed(5)}, ${p.longitude.toStringAsFixed(5)}' : context.t('location.noPoint'),
                        style: ts(12, color: t.muted, mono: p != null),
                      ),
                    ),
                    Btn(label: context.t('location.send'), icon: 'send', height: 44, expand: false, busy: _sending, onPressed: p == null ? null : _send),
                  ],
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
