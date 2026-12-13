import java.io.PrintStream;

public final class AwfyRunner {
  private static void invoke(Benchmark benchmark, int size) {
    if (!benchmark.innerBenchmarkLoop(size)) {
      throw new IllegalStateException(benchmark.getClass().getName() + " failed verification at size " + size);
    }
  }

  public static void main(String[] args) throws ReflectiveOperationException {
    if (args.length != 4) {
      throw new IllegalArgumentException("Expected class name, size, warmups and samples");
    }
    int size = Integer.parseInt(args[1]);
    int warmups = Integer.parseInt(args[2]);
    int samples = Integer.parseInt(args[3]);
    if (size <= 0 || warmups < 0 || samples < 0) {
      throw new IllegalArgumentException("Expected positive size and nonnegative warmups and samples");
    }

    // Some upstream oracles print diagnostics to stdout for unsupported sizes.
    PrintStream protocol = System.out;
    System.setOut(System.err);
    Benchmark benchmark = Class.forName(args[0]).asSubclass(Benchmark.class)
        .getDeclaredConstructor().newInstance();
    if (warmups == 0 && samples == 0) {
      invoke(benchmark, size);
    }
    for (int i = 0; i < warmups; i++) {
      invoke(benchmark, size);
    }
    for (int i = 0; i < samples; i++) {
      long start = System.nanoTime();
      invoke(benchmark, size);
      long elapsed = System.nanoTime() - start;
      protocol.println("SAMPLE," + i + "," + elapsed + ",1");
    }
    protocol.println("OK");
  }
}
