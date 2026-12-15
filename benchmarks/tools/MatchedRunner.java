import static java.lang.Math.addExact;
import static java.lang.Math.multiplyExact;
import static java.lang.Math.subtractExact;

import java.nio.IntBuffer;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.OptionalInt;
import java.util.function.Consumer;
import java.util.function.IntUnaryOperator;

/** JDK 17 controls for suites/matched. Each row has an independent Kagari/Rust oracle. */
public final class MatchedRunner {
  private static volatile int size;
  private static volatile long sink;

  private record Case(String name, int input, int expected, IntUnaryOperator run) {
    long batch(int count) {
      long sum = 0;
      long start = System.nanoTime();
      for (int i = 0; i < count; i++) {
        sum += run.applyAsInt(size);
      }
      long elapsed = System.nanoTime() - start;
      sink = sum;
      if (sum != (long) expected * count) {
        throw new AssertionError(name + " produced " + sum + " for " + count + " invocations");
      }
      return elapsed;
    }

    void measure() {
      size = input;
      int count = 1;
      while (batch(count) < 20_000_000L) {
        count = multiplyExact(2, count);
      }
      for (int i = 0; i < 6; i++) {
        batch(count);
      }
      for (int i = 0; i < 11; i++) {
        long elapsed = batch(count);
        System.out.println(name + "," + input + "," + count + "," + i + "," + elapsed + "," + sink);
      }
      if (reusePacked && run instanceof ExpandedMap table) {
        table.checkPositions(input);
      }
    }
  }

  private static int arithmetic(int n) {
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      sum = addExact(sum, i % 97);
    }
    return sum;
  }

  private static int branches(int n) {
    int state = 7;
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = addExact(multiplyExact(state, 17), 13) % 65521;
      if (state % 3 == 0) {
        sum = addExact(sum, state % 97);
      } else {
        sum = addExact(sum, state % 31);
      }
    }
    return sum;
  }

  private static int mix(int value) {
    return addExact(multiplyExact(value, 17), 13) % 65521;
  }

  private static int calls(int n) {
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      sum = addExact(sum, mix(i % 97));
    }
    return sum;
  }

  private static int fib(int n) {
    return n < 2 ? n : addExact(fib(subtractExact(n, 1)), fib(subtractExact(n, 2)));
  }

  private static int direct(int n) {
    int state = 1;
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = addExact(multiplyExact(state, 3), 7) % 251;
      sum = addExact(sum, state);
    }
    return sum;
  }

  private static int step(int state) {
    return addExact(multiplyExact(state, 3), 7) % 251;
  }

  private static int helper(int n) {
    int state = 1;
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = step(state);
      sum = addExact(sum, state);
    }
    return sum;
  }

  private interface Step {
    int step(int state);
  }

  private static final class Concrete implements Step {
    public int step(int state) {
      return addExact(multiplyExact(state, 3), 7) % 251;
    }
  }

  private static int dispatch(int n) {
    Step receiver = new Concrete();
    int state = 1;
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = receiver.step(state);
      sum = addExact(sum, state);
    }
    return sum;
  }

  private static final class Counter {
    int value;

    Counter(int value) {
      this.value = value;
    }

    int get() {
      return value;
    }

    void set(int value) {
      this.value = value;
    }
  }

  private static int switchDispatch(int n) {
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      int value = switch (i & 7) {
        case 0 -> 7;
        case 1 -> 19;
        case 2 -> 3;
        case 3 -> 29;
        case 4 -> 11;
        case 5 -> 23;
        case 6 -> 5;
        case 7 -> 17;
        default -> 0;
      };
      sum = addExact(sum, value);
    }
    return sum;
  }

  // Keep the same selection in a separate ordinary method. HotSpot
  // decides whether to inline it with the caller's loop profile.
  private static int switchStep(int sum, int i) {
    int value = switch (i & 7) {
      case 0 -> 7;
      case 1 -> 19;
      case 2 -> 3;
      case 3 -> 29;
      case 4 -> 11;
      case 5 -> 23;
      case 6 -> 5;
      case 7 -> 17;
      default -> 0;
    };
    return addExact(sum, value);
  }

  private static final String PALETTE =
      "OAJDIBNGFLCKPEMHBFCIADOEMKJPGLNHLKCJBMIAHPGDFONEIMGFJDPHELOACNKB"
      + "JLFMBEPIKDONGAHCADHLBMJGEKFPNICOHEMKABODJCINPFGLBNJGAKIODMFPEHCL"
      + "PGCBEHJNKLOAIDFMCGMFBPIHDKALEONJKBNMLPJAOEDHFGICNILJOFEDCGAMHKBP"
      + "AEOPBILFKDNGJCMHMDNKFJAIBLOHGPECJCOHLFMAPGIENDBKGEFACMBNJHDIPKLO";

  private static int decodePixel(int code) {
    return PALETTE.charAt(code);
  }

  private static int paletteCall(int n) {
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      sum = addExact(sum, i ^ decodePixel(i & 255));
    }
    return sum;
  }

  private static int switchCall(int n) {
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      sum = switchStep(sum, i);
    }
    return sum;
  }

  private static int sampleDelta(int sample, Counter state) {
    int previous = state.value;
    state.value = sample;
    return sample < previous ? subtractExact(previous, sample) : subtractExact(sample, previous);
  }

  private static int deltaCall(int n) {
    Counter state = new Counter(0);
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      sum = addExact(sum, sampleDelta(subtractExact(i & 255, 128), state));
    }
    return addExact(sum, state.value);
  }

  private static int pairDelta(Counter input, Counter state) {
    int sample = input.value;
    int previous = state.value;
    state.value = sample;
    return sample < previous ? subtractExact(previous, sample) : subtractExact(sample, previous);
  }

  private static int deltaPair(int n) {
    Counter state = new Counter(0);
    Counter staging = new Counter(0);
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      Counter input = (i & 7) == 2 ? state : staging;
      input.value = subtractExact(i & 255, 128);
      sum = addExact(sum, pairDelta(input, state));
    }
    return addExact(sum, state.value);
  }

  private static int windowDelta(int[] history, int write, int read, int sample) {
    history[write] = sample;
    int baseline = history[read];
    return sample < baseline ? subtractExact(baseline, sample) : subtractExact(sample, baseline);
  }

  private static int deltaWindow(int n) {
    int[] history = new int[8];
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      int slot = i & 7;
      int reference = slot == 2 ? slot : slot ^ 4;
      sum = addExact(sum, windowDelta(history, slot, reference, subtractExact(i & 255, 128)));
    }
    return addExact(sum, history[subtractExact(n, 1) & 7]);
  }

  private static int field(int n) {
    Counter counter = new Counter(1);
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      counter.value = addExact(multiplyExact(counter.value, 3), 7) % 251;
      sum = addExact(sum, counter.value);
    }
    return sum;
  }

  private static int arrays(int n) {
    var values = new ArrayList<Integer>();
    for (int i = 0; i < n; i = addExact(i, 1)) {
      values.add(i % 97);
    }
    for (int i = 0; i < n; i = addExact(i, 1)) {
      values.set(i, addExact(multiplyExact(values.get(i), 3), 1));
    }
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      sum = addExact(sum, values.get(i));
    }
    return sum;
  }

  private static int maps(int n) {
    var values = new HashMap<Integer, Integer>();
    for (int i = 0; i < n; i = addExact(i, 1)) {
      values.put(addExact(multiplyExact(i, 17), 1), i % 97);
    }
    for (int i = 0; i < n; i = addExact(i, 1)) {
      int key = addExact(multiplyExact(i, 17), 1);
      values.put(key, addExact(values.getOrDefault(key, -1), 1));
    }
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      sum = addExact(sum, values.getOrDefault(addExact(multiplyExact(i, 17), 1), -1));
    }
    return sum;
  }

  // Packed storage is cleared inside each invocation. When reuse is disabled
  // the JVM provides the zeroes as part of the timed allocation.
  private static final int ROWS = 1000;
  private static final boolean reusePacked = Boolean.getBoolean("kagari.reusePacked");
  private static final int[] scratch = reusePacked ? new int[256] : null;
  private static final int[] vector = reusePacked ? new int[ROWS] : null;

  private static int[] cleared(int[] storage, int length) {
    if (storage == null) {
      return new int[length];
    }
    Arrays.fill(storage, 0, length, 0);
    return storage;
  }

  private static int expandedVector(int n) {
    int[] data = cleared(vector, n);
    for (int i = 0; i < n; i++) {
      data[i] = i % 97;
    }
    for (int i = 0; i < n; i++) {
      data[i] = addExact(multiplyExact(data[i], 3), 1);
    }
    int sum = 0;
    for (int i = 0; i < n; i++) {
      sum = addExact(sum, data[i]);
    }
    return sum;
  }

  // Both streams use the same Java method. Read the stride once per
  // invocation, alongside the runner's volatile size.
  private static final class ExpandedMap implements IntUnaryOperator {
    private static final int BUCKETS = 2048;
    private final int[] keyBuffer = reusePacked ? new int[BUCKETS] : null;
    private final int[] valueBuffer = reusePacked ? new int[BUCKETS] : null;
    private volatile int stride;

    ExpandedMap(int stride) {
      this.stride = stride;
    }

    private static int probe(int[] keys, int key) {
      int at = key & (BUCKETS - 1);
      while (keys[at] != 0 && keys[at] != key) {
        at = (at + 1) & (BUCKETS - 1);
      }
      return at;
    }

    private static int get(int[] keys, int[] values, int key) {
      int at = probe(keys, key);
      return keys[at] == key ? values[at] : -1;
    }

    private static void insert(int[] keys, int[] values, int key, int value) {
      int at = probe(keys, key);
      keys[at] = key;
      values[at] = value;
    }

    @Override
    public int applyAsInt(int n) {
      int step = stride;
      // The same bounds as the CLIF caller prove unique, positive int keys
      // and enough empty buckets throughout the initial fill.
      if (n < 0 || n > BUCKETS / 2 || step < 1 || step > BUCKETS) {
        throw new IllegalArgumentException();
      }
      int[] keys = cleared(keyBuffer, BUCKETS);
      int[] values = cleared(valueBuffer, BUCKETS);
      for (int i = 0; i < n; i++) {
        insert(keys, values, i * step + 1, i % 97);
      }
      for (int i = 0; i < n; i++) {
        int key = i * step + 1;
        int updated = addExact(get(keys, values, key), 1);
        insert(keys, values, key, updated); // Probe again, as in map_expanded.
      }
      int sum = 0;
      for (int i = 0; i < n; i++) {
        sum = addExact(sum, get(keys, values, i * step + 1));
      }
      return sum;
    }

    // Both streams have the same checksum. Check the final reusable layout
    // separately after timing, using a first-vacancy oracle.
    void checkPositions(int n) {
      boolean[] occupied = new boolean[BUCKETS];
      for (int i = 0; i < n; i++) {
        int key = i * stride + 1;
        int at = key % BUCKETS;
        while (occupied[at]) {
          at = (at + 1) % BUCKETS;
        }
        occupied[at] = true;
        if (keyBuffer[at] != key || valueBuffer[at] != i % 97 + 1) {
          throw new AssertionError("Incorrect key or value in bucket " + at);
        }
      }
      for (int at = 0; at < BUCKETS; at++) {
        if (!occupied[at] && (keyBuffer[at] != 0 || valueBuffer[at] != 0)) {
          throw new AssertionError("Expected empty bucket " + at);
        }
      }
    }
  }

  private static int packed(int n) {
    int[] values = cleared(scratch, 256);
    for (int i = 0; i < n; i = addExact(i, 1)) {
      int index = i & 255;
      values[index] = addExact(values[index], 1);
    }
    return addExact(addExact(values[0], multiplyExact(2, values[127])), multiplyExact(4, values[255]));
  }

  private static int getter(int n) {
    Counter counter = new Counter(0);
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      counter.value = addExact(state, 1);
      state = counter.get();
    }
    return state;
  }

  private static int methods(int n) {
    Counter counter = new Counter(0);
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      counter.set(addExact(state, 1));
      state = counter.get();
    }
    return state;
  }

  private static int increment(int value) {
    return addExact(value, 1);
  }

  private static <T> T relay(T value) {
    return value;
  }

  private static int forward(int value) {
    return relay(increment(relay(value)));
  }

  private static int forwarded(int n) {
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = forward(state);
    }
    return state;
  }

  private static int last(int a, int b, int c, int d, int e) {
    return e;
  }

  private static int multi(int n) {
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      sum = addExact(sum, last(3, 5, 7, 11, 13));
    }
    return sum;
  }

  private static int read(Counter value) {
    return value.value;
  }

  private static int allocated(int n) {
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = read(new Counter(addExact(state, 1)));
    }
    return state;
  }

  private static int reused(int n) {
    Counter value = new Counter(0);
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      value.value = addExact(state, 1);
      state = read(value);
    }
    return state;
  }

  private static OptionalInt optionSource(boolean pass) {
    return pass ? OptionalInt.of(2) : OptionalInt.empty();
  }

  private static OptionalInt optionStep(boolean pass) {
    OptionalInt source = optionSource(pass);
    return source.isPresent() ? OptionalInt.of(addExact(source.getAsInt(), 1)) : source;
  }

  private static int options(int n) {
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      OptionalInt item = optionStep((i & 1) == 0);
      if (item.isPresent()) {
        sum = addExact(sum, item.getAsInt());
      }
    }
    return sum;
  }

  private record Result(boolean ok, int payload) {}

  private static Result resultSource(boolean pass) {
    return pass ? new Result(true, 2) : new Result(false, 7);
  }

  private static Result resultStep(boolean pass) {
    Result source = resultSource(pass);
    return source.ok ? new Result(true, addExact(source.payload, 1)) : source;
  }

  private static int results(int n) {
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      Result item = resultStep((i & 1) == 0);
      sum = item.ok ? addExact(sum, item.payload) : subtractExact(sum, item.payload);
    }
    return sum;
  }

  private interface ReadValue {
    int read();
  }

  private record First(int read) implements ReadValue {}
  private record Second(int read) implements ReadValue {}
  private record Third(int read) implements ReadValue {}

  private static int polymorphic(int n) {
    ReadValue first = new First(1);
    ReadValue second = new Second(2);
    ReadValue third = new Third(3);
    int sum = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      sum = addExact(sum, first.read());
      ReadValue previous = first;
      first = second;
      second = third;
      third = previous;
    }
    return sum;
  }

  private static int stateless(int n) {
    IntUnaryOperator next = value -> addExact(value, 1);
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = next.applyAsInt(state);
    }
    return state;
  }

  private static int captured(int n) {
    int offset = 1;
    IntUnaryOperator next = value -> addExact(value, offset);
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = next.applyAsInt(state);
    }
    return state;
  }

  private static int cell(int n) {
    Counter offset = new Counter(1);
    IntUnaryOperator next = value -> {
      int result = addExact(value, offset.value);
      offset.value = 1;
      return result;
    };
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = next.applyAsInt(state);
    }
    return state;
  }

  private static int index(int n) {
    int[] values = {1, 2, 3, 4, 5, 6, 7, 8};
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = addExact(state, values[i & 7]);
    }
    return state;
  }

  private static int buffer(int n) {
    IntBuffer values = IntBuffer.allocate(8);
    for (int i = 0; i < 8; i = addExact(i, 1)) {
      values.put(i, addExact(i, 1));
    }
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = addExact(state, values.get(i & 7));
    }
    return state;
  }

  private static ArrayList<Integer> items() {
    return new ArrayList<>(List.of(1, 2, 3, 4, 5, 6, 7, 8));
  }

  private static int vecIndex(int n) {
    var values = items();
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 1)) {
      state = addExact(state, values.get(i & 7));
    }
    return state;
  }

  private static int vecIter(int n) {
    var values = items();
    int state = 0;
    for (int i = 0; i < n; i = addExact(i, 8)) {
      var cursor = values.iterator();
      while (cursor.hasNext()) {
        state = addExact(state, cursor.next());
      }
    }
    return state;
  }

  private static int vecEach(int n) {
    var values = items();
    Counter state = new Counter(0);
    Consumer<Integer> add = value -> state.value = addExact(state.value, value);
    for (int i = 0; i < n; i = addExact(i, 8)) {
      values.iterator().forEachRemaining(add);
    }
    return state.value;
  }

  public static void main(String[] args) {
    Case[] cases = {
      new Case("arithmetic", 50000, 2398830, MatchedRunner::arithmetic),
      new Case("branches", 30000, 775385, MatchedRunner::branches),
      new Case("calls", 10000, 8283268, MatchedRunner::calls),
      new Case("fibonacci", 20, 6765, MatchedRunner::fib),
      new Case("forms_direct", 5000, 569840, MatchedRunner::direct),
      new Case("forms_helper", 5000, 569840, MatchedRunner::helper),
      new Case("forms_interface", 5000, 569840, MatchedRunner::dispatch),
      new Case("forms_field", 5000, 569840, MatchedRunner::field),
      new Case("switch_dispatch", 50003, 712529, MatchedRunner::switchDispatch),
      new Case("switch_call", 50003, 712529, MatchedRunner::switchCall),
      new Case("delta_call", 50003, 99614, MatchedRunner::deltaCall),
      new Case("delta_pair", 50003, 93363, MatchedRunner::deltaPair),
      new Case("delta_window", 50003, 320410, MatchedRunner::deltaWindow),
      new Case("palette_call", 50003, 1250128678, MatchedRunner::paletteCall),
      new Case("arrays", 2000, 286670, MatchedRunner::arrays),
      new Case("maps", 1000, 47995, MatchedRunner::maps),
      new Case("array_i32_rw", 50003, 1366, MatchedRunner::packed),
      new Case("field_getter", 50003, 50003, MatchedRunner::getter),
      new Case("field_methods", 50003, 50003, MatchedRunner::methods),
      new Case("step_forward", 50003, 50003, MatchedRunner::forwarded),
      new Case("call_multi_arg_scalar", 50003, 650039, MatchedRunner::multi),
      new Case("alloc_short_lived_struct", 50003, 50003, MatchedRunner::allocated),
      new Case("alloc_struct_reuse_control", 50003, 50003, MatchedRunner::reused),
      new Case("option_chain", 50003, 75006, MatchedRunner::options),
      new Case("result_chain", 50003, -100001, MatchedRunner::results),
      new Case("interface_poly", 50003, 100005, MatchedRunner::polymorphic),
      new Case("closure_stateless", 50003, 50003, MatchedRunner::stateless),
      new Case("closure_captured_read", 50003, 50003, MatchedRunner::captured),
      new Case("closure_captured_cell", 50003, 50003, MatchedRunner::cell),
      new Case("array_index", 50000, 225000, MatchedRunner::index),
      new Case("buffer_read", 50000, 225000, MatchedRunner::buffer),
      new Case("vec_index", 50000, 225000, MatchedRunner::vecIndex),
      new Case("vec_iter", 50000, 225000, MatchedRunner::vecIter),
      new Case("vec_each", 50000, 225000, MatchedRunner::vecEach),
      new Case("vec_expanded_reserved", ROWS, 141985, MatchedRunner::expandedVector),
      new Case("map_expanded_full", ROWS, 47995, new ExpandedMap(17)),
      new Case("map_expanded_clustered", ROWS, 47995, new ExpandedMap(8))
    };
    System.out.println("workload,size,batch,sample,ns,checksum");
    if (args.length == 0) {
      for (Case c : cases) {
        c.measure();
      }
    } else {
      for (String name : args) {
        Arrays.stream(cases).filter(c -> c.name.equals(name)).findFirst()
            .orElseThrow(() -> new IllegalArgumentException(name)).measure();
      }
    }
  }
}
