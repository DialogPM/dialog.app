import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/conversation/location.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:latlong2/latlong.dart';

void main() {
  test('a live location message is read from the core', () {
    final m = Message.fromJson({
      'id': 'm1', 'conversation_id': 'c1', 'sender_account_id': 'a', 'sender_name': 'Ana', 'outgoing': false, 'kind': 'location',
      'location': {'lat': 45.0, 'lng': 25.0}, 'status': 'delivered', 'sent_at': 1, 'received_at': 1, 'deleted': false, 'forwarded': false,
      'live_location': {'until': 4102444800000, 'updated_at': 5, 'accuracy': 12, 'active': true, 'ended_at': null, 'kept': false, 'this_device': false},
    });
    expect(m.liveLocation?.running, isTrue);
    expect(m.liveLocation?.accuracy, 12.0);
    final ended = Message.fromJson({'id': 'm2', 'kind': 'location', 'live_location': {'until': 10, 'updated_at': 5, 'active': true}});
    expect(ended.liveLocation?.running, isFalse, reason: 'its end has passed');
    expect(Message.fromJson({'id': 'm3', 'kind': 'location'}).liveLocation, isNull);
  });

  test('the small map stays inside the block of tiles around the point', () {
    const w = 290.0, h = 132.0;
    for (final p in const [LatLng(45.4318, 25.5574), LatLng(52.52, 13.405), LatLng(-33.86, 151.21), LatLng(0.0001, -0.0001)]) {
      final view = bubbleBlock(p, w, h);
      // The point is inside the block, and so is the whole view.
      expect(view.bounds.contains(p), isTrue, reason: '$p');
      expect(view.bounds.contains(view.center), isTrue);
      // The block is one zoom-14 tile: about 2.4 km of longitude wide at most.
      expect(view.bounds.east - view.bounds.west, lessThan(360 / (1 << 14)));
    }
  });
}
