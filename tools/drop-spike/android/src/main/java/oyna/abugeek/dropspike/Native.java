package oyna.abugeek.dropspike;

final class Native {
    static { System.loadLibrary("drop_spike"); }
    static native int start();
}
