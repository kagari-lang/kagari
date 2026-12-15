// Stateful reference control for world.kgr. Use JDK 17 or newer.
import java.io.PrintWriter;
import java.lang.management.GarbageCollectorMXBean;
import java.lang.management.ManagementFactory;

public final class GameTick {
    private record Update(int energy, int buff, int points) {}

    private static final class Player {
        final int base, gear;
        int energy, buff;

        Player(int seed, int slot) {
            base = 20 + (seed + slot * 7) % 31;
            gear = (seed + slot * 3) % 10;
            energy = (seed + slot * 13) % 200;
            buff = slot % 5;
        }

        Update resolve(int pulse) {
            int duration = buff;
            if ((gear + pulse) % 17 == 0) {
                duration = 10;
            } else if (duration > 0) {
                duration--;
            }
            int power = base + gear;
            if (duration > 0) power += 13;
            int next = energy + power;
            int points = 0;
            if (next >= 200) {
                next -= 200;
                points = power + pulse;
            }
            return new Update(next, duration, points);
        }

        int state() {
            return energy + 200 * (buff + 11 * (gear + 10 * base));
        }
    }

    private final Player[] rows;
    private final int seed;
    private int reads, commits, last;

    private GameTick(int count, int seed) {
        this.seed = seed;
        rows = new Player[count];
        for (int i = 0; i < count; i++) rows[i] = new Player(seed, i);
    }

    private int tick() {
        int pulse = (seed + reads * 7 + last) % 113;
        reads++;
        int total = 0;
        for (Player player : rows) {
            Update update = player.resolve(pulse);
            player.energy = update.energy();
            player.buff = update.buff();
            total += update.points();
        }
        last = total;
        commits++;
        return total;
    }

    private record Snapshot(GarbageCollectorMXBean bean, long count, long millis) {
        Snapshot(GarbageCollectorMXBean bean) {
            this(bean, bean.getCollectionCount(), bean.getCollectionTime());
        }

        void report() {
            if (count >= 0 && millis >= 0) {
                System.err.println("gc," + bean.getName() + "," + (bean.getCollectionCount() - count)
                        + "," + (bean.getCollectionTime() - millis));
            }
        }
    }

    public static void main(String[] args) {
        if (args.length != 4) throw new IllegalArgumentException("expected ACTORS PLAYERS TICKS SEED");
        int count = Integer.parseInt(args[0]);
        int players = Integer.parseInt(args[1]);
        int ticks = Integer.parseInt(args[2]);
        int seed = Integer.parseInt(args[3]);
        if (count < 1 || count > 8 || players < 1 || players > 4096
                || ticks < 1 || ticks > 1_000_000 || seed < 0 || seed > 1_000_000) {
            throw new IllegalArgumentException("invalid input");
        }
        long start = System.nanoTime();
        GameTick[] actors = new GameTick[count];
        for (int i = 0; i < count; i++) actors[i] = new GameTick(players, seed + i * 31);
        System.err.println("actors_ns," + (System.nanoTime() - start));
        long[] times = new long[ticks];
        int[] scores = new int[ticks * count];
        Snapshot[] counters = "1".equals(System.getenv("TICK_COUNTERS"))
                ? ManagementFactory.getGarbageCollectorMXBeans().stream()
                        .map(Snapshot::new).toArray(Snapshot[]::new)
                : null;
        for (int frame = 0; frame < ticks; frame++) {
            start = System.nanoTime();
            for (int i = 0; i < count; i++) scores[frame * count + i] = actors[i].tick();
            times[frame] = System.nanoTime() - start;
        }
        if (counters != null) {
            for (Snapshot counter : counters) counter.report();
        }
        PrintWriter out = new PrintWriter(System.out);
        out.println("phase,id,ns,values");
        for (int frame = 0; frame < ticks; frame++) {
            out.print("tick," + frame + "," + times[frame] + "," + scores[frame * count]);
            for (int i = 1; i < count; i++) out.print(" " + scores[frame * count + i]);
            out.println();
        }
        for (int i = 0; i < count; i++) {
            GameTick actor = actors[i];
            if (actor.reads != ticks || actor.commits != ticks) throw new AssertionError("missing tick");
            out.print("state," + i + ",0," + actor.rows[0].state());
            for (int k = 1; k < players; k++) out.print(" " + actor.rows[k].state());
            out.println();
        }
        if (out.checkError()) throw new IllegalStateException("could not write samples");
    }
}
