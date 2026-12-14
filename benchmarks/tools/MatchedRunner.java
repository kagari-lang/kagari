import static java.lang.Math.addExact;
import static java.lang.Math.multiplyExact;
import static java.lang.Math.subtractExact;

import java.nio.IntBuffer;
import java.util.ArrayList;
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

  // The raw Cranelift comparison isolates access and clearing from allocation.
  private static final int[] scratch = Boolean.getBoolean("kagari.reusePacked") ? new int[256] : null;

  private static int packed(int n) {
    int[] values = scratch;
    if (values == null) {
      values = new int[256];
    } else {
      java.util.Arrays.fill(values, 0);
    }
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
      new Case("vec_each", 50000, 225000, MatchedRunner::vecEach)
    };
    System.out.println("workload,size,batch,sample,ns,checksum");
    if (args.length == 0) {
      for (Case c : cases) {
        c.measure();
      }
    } else {
      for (String name : args) {
        java.util.Arrays.stream(cases).filter(c -> c.name.equals(name)).findFirst()
            .orElseThrow(() -> new IllegalArgumentException(name)).measure();
      }
    }
  }
}
