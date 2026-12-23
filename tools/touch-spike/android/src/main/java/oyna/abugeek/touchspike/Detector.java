package oyna.abugeek.touchspike;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * Decides when two devices touched. Same rules as apple/Detector.swift:
 * change both, then run ../check.sh.
 *
 * This is only a hint about who is close. RSSI can be faked, so a real
 * feature must still go through pairing and the Drop policy.
 */
final class Detector {
    static final long WINDOW = 800; // ms between the two bumps, including radio delay
    static final long COOLDOWN = 2000;
    private static final long NEVER = Long.MIN_VALUE / 2;

    static final class Peer {
        boolean hasMotion;
        int counter;
        long bumpAt = NEVER;
        final List<long[]> samples = new ArrayList<>(); // {at, rssi}
    }

    static final int RSSI_MIN = -50; // tune per device pair from the logs
    final boolean hasMotion;
    final Map<Integer, Peer> peers = new HashMap<>();
    long bumpAt = NEVER;
    private long matchedAt = NEVER;

    Detector(boolean hasMotion) {
        this.hasMotion = hasMotion;
    }

    /** Returns the touched peer, or null. */
    Integer ownBump(long now) {
        bumpAt = now;
        return check(now);
    }

    /** Returns the touched peer, or null. */
    Integer peerSeen(int id, boolean motion, int counter, int rssi, long now) {
        if (rssi >= 0) return null; // 127 means "not available"
        Peer peer = peers.get(id);
        if (peer == null) {
            peer = new Peer();
            peer.hasMotion = motion;
            peer.counter = counter;
            peers.put(id, peer);
        }
        // Only a counter that moved forward is a bump; scanners can replay old ones.
        int ahead = (counter - peer.counter) & 0xff;
        if (ahead >= 1 && ahead <= 127) {
            peer.counter = counter;
            peer.bumpAt = now;
        }
        peer.samples.add(new long[] {now, rssi});
        peer.samples.removeIf(s -> now - s[0] > WINDOW);
        return check(now);
    }

    /** Median of the recent samples, or null when there are too few. */
    Integer rssi(int id, long now) {
        Peer peer = peers.get(id);
        if (peer == null) return null;
        long[] recent = peer.samples.stream().filter(s -> now - s[0] <= WINDOW).mapToLong(s -> s[1]).sorted().toArray();
        return recent.length < 2 ? null : (int) recent[recent.length / 2];
    }

    private Integer check(long now) {
        if (now - matchedAt < COOLDOWN) return null;
        // Every side that can feel a bump must have felt one; two computers never match.
        if (hasMotion && now - bumpAt > WINDOW) return null;
        Integer best = null;
        int bestRssi = RSSI_MIN - 1;
        for (Map.Entry<Integer, Peer> entry : peers.entrySet()) {
            Peer peer = entry.getValue();
            if (!peer.hasMotion && !hasMotion) continue;
            if (peer.hasMotion && now - peer.bumpAt > WINDOW) continue;
            Integer rssi = rssi(entry.getKey(), now);
            if (rssi != null && rssi > bestRssi) {
                best = entry.getKey();
                bestRssi = rssi;
            }
        }
        if (best != null) matchedAt = now;
        return best;
    }

    /** Self-check, run by ../check.sh. */
    public static void main(String[] args) {
        expect("both bump, close", true, run(true, true, -35, 0, 300));
        expect("both bump, far", false, run(true, true, -60, 0, 300));
        expect("only I bump", false, run(true, true, -35, 0, -1));
        expect("only peer bumps", false, run(true, true, -35, -1, 300));
        expect("bumps too far apart", false, run(true, true, -35, 0, 1500));
        expect("phone to laptop", true, run(true, false, -35, 0, -1));
        expect("laptop sees phone", true, run(false, true, -35, -1, 300));
        expect("two laptops", false, run(false, false, -35, -1, -1));
        Detector d = new Detector(true);
        d.peerSeen(1, true, 5, -35, 0);
        d.peerSeen(1, true, 4, -35, 10);
        expect("replayed old counter", false, d.ownBump(20) != null);
        d.peerSeen(1, true, 5, 127, 30);
        expect("missing RSSI ignored", true, d.rssi(1, 30) == -35);
        System.out.println("Detector.java ok");
    }

    private static boolean run(boolean mine, boolean theirs, int rssi, long ownAt, long peerAt) {
        Detector d = new Detector(mine);
        boolean hit = false;
        for (long t = -500; t <= 2500; t += 100) {
            if (t == ownAt) hit |= d.ownBump(t) != null;
            hit |= d.peerSeen(7, theirs, peerAt >= 0 && t >= peerAt ? 0 : 255, rssi, t) != null; // wraps
        }
        return hit;
    }

    private static void expect(String what, boolean want, boolean got) {
        if (want != got) throw new AssertionError(what + ": expected " + want);
    }
}
