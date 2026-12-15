import java.io.PrintStream;

public final class AwfyRunner {
  private static void invoke(Benchmark benchmark, int size, int passes) {
    boolean verified = passes == 0
        ? benchmark.innerBenchmarkLoop(size)
        : ((Havlak) benchmark).verifyResult(new havlak.LoopTesterApp().main(size, passes, 10, 10, 5), size);
    if (!verified) {
      throw new IllegalStateException(benchmark.getClass().getName() + " failed verification at size " + size);
    }
  }

  private static long timedBatch(Benchmark benchmark, int size, int passes, int batch) {
    long start = System.nanoTime();
    for (int i = 0; i < batch; i++) {
      invoke(benchmark, size, passes);
    }
    return System.nanoTime() - start;
  }

  private static int batchSize(int batchMs, long elapsedNs) {
    long targetNs = batchMs * 1_000_000L;
    long count = 1 + (targetNs - 1) / Math.max(1L, elapsedNs);
    return (int) Math.min(1024L, count);
  }

  public static void main(String[] args) throws ReflectiveOperationException {
    if (args.length != 6) {
      throw new IllegalArgumentException("Expected class name, size, warmups, samples, batch_ms and passes");
    }
    int size = Integer.parseInt(args[1]);
    int warmups = Integer.parseInt(args[2]);
    int samples = Integer.parseInt(args[3]);
    int batchMs = Integer.parseInt(args[4]);
    int passes = Integer.parseInt(args[5]);
    if (size <= 0 || warmups < 0 || samples < 0 || batchMs < 0 || passes < 0) {
      throw new IllegalArgumentException("Expected positive size and nonnegative warmups, samples, batch_ms and passes");
    }
    boolean calibrate = batchMs > 0 && samples > 0;
    if (calibrate && warmups == 0) {
      throw new IllegalArgumentException("Batch calibration requires a warmup");
    }

    // Some upstream oracles print diagnostics to stdout for unsupported sizes.
    PrintStream protocol = System.out;
    System.setOut(System.err);
    Benchmark benchmark = Class.forName(args[0]).asSubclass(Benchmark.class)
        .getDeclaredConstructor().newInstance();
    if (passes > 0 && !(benchmark instanceof Havlak)) {
      throw new IllegalArgumentException("Positive passes are only valid for Havlak");
    }
    if (warmups == 0 && samples == 0) {
      invoke(benchmark, size, passes);
    }
    long[] elapsed = new long[samples];
    int batch = 1;
    for (int i = 0; i < warmups; i++) {
      if (calibrate && i == warmups - 1) {
        batch = batchSize(batchMs, timedBatch(benchmark, size, passes, 1));
      } else {
        invoke(benchmark, size, passes);
      }
    }
    // Linking protocol string concatenation can retire warmed C2 code.
    // Defer all output until the last verified sample has completed.
    for (int i = 0; i < samples; i++) {
      elapsed[i] = timedBatch(benchmark, size, passes, batch);
    }
    if (samples > 0) {
      protocol.println("BATCH," + batch);
    }
    for (int i = 0; i < samples; i++) {
      protocol.println("SAMPLE," + i + "," + elapsed[i] + ",1");
    }
    protocol.println("OK");
  }
}
