// How a call is set up quickly (port of app/src/lib/callSetup.ts), in what state/calls.dart does:
// - The caller's candidates go out while the phone rings, right after the offer and to every
//   device of the peer, so the connection starts with the answer instead of after it. They carry
//   this phone's addresses: only to someone whose chat is accepted here (a contact, a chat we
//   started before or wrote in, an accepted request). For anyone else they wait for the answer.
// - The side that is called asks for the servers and opens its peer connection while it rings,
//   and gathers its own candidates. Nothing goes to the caller before the answer, and nothing of
//   the caller's is given to the connection either: its candidates, and the offer itself, would
//   make the phone send to addresses the caller chose, which tells them ours.
//
// The server's operator can turn off either (core/call_rules.dart): the candidates then always wait
// for the answer, and the connection is opened with it.

import 'call_checks.dart' show maxRemoteIce;

/// Whether our candidates wait. [accepted]: the peer's chat was accepted before this call;
/// [offerSent]: our first offer is out; [peerKnown]: we know which device we talk to (after the
/// answer, so also in a restart).
bool holdLocalIce({required bool outgoing, required bool peerKnown, required bool accepted, required bool offerSent}) =>
    outgoing && !peerKnown && !(accepted && offerSent);

/// Whether the device that answered gets the [early] candidates it was sent while ringing once
/// more: it drops those that came before it knew of the call. Not when both together would use
/// up what it takes in one call, and leave no room for later ones.
bool resendEarlyIce(int early) => early * 2 <= maxRemoteIce;
