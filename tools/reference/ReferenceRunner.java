import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import se.krka.kahlua.j2se.J2SEPlatform;
import se.krka.kahlua.luaj.compiler.LuaCompiler;
import se.krka.kahlua.vm.JavaFunction;
import se.krka.kahlua.vm.KahluaTable;
import se.krka.kahlua.vm.KahluaThread;
import se.krka.kahlua.vm.LuaClosure;

/**
 * Runs one Lua file in a real Kahlua (upstream Kahlua2 or Project Zomboid's, whichever is on the classpath), with the
 * same extra globals kahlua-rs's runner gives: {@code require} resolved against module roots, {@code ARGS},
 * {@code clock()} and {@code claim(name)}. Its output is the reference kahlua-rs is compared with.
 *
 * <p>Arguments: the script, then {@code --root DIR} any number of times, then {@code --} and the script's arguments.
 * Prints {@code REFERENCE ERROR <message>} and exits 1 when the script raises an error.
 *
 * <p>{@code -Dkahlua.workers=N} runs the same script in N threads, each with its own environment and
 * {@code KahluaThread}, sharing only {@code claim(name)}, which is true for the first worker to ask for a name.
 * With one worker (the default) the script runs on the main thread and {@code claim} is always true.
 */
public final class ReferenceRunner {
    public static void main(String[] args) throws Exception {
        Path script = Path.of(args[0]).toRealPath();
        List<Path> roots = new ArrayList<>();
        int i = 1;
        while (i < args.length && args[i].equals("--root")) {
            roots.add(Path.of(args[i + 1]).toRealPath());
            i += 2;
        }
        if (i < args.length && args[i].equals("--")) i++;
        roots.add(script.getParent());
        List<String> scriptArgs = new ArrayList<>(List.of(args).subList(i, args.length));

        int workers = Integer.parseInt(System.getProperty("kahlua.workers", "1"));
        if (workers < 1) throw new IllegalArgumentException("kahlua.workers must be at least 1");
        // The claimed names: the first worker to ask for one gets it, as kahlua-rs's own pool::run gives it.
        Set<String> claimed = Collections.newSetFromMap(new ConcurrentHashMap<>());

        if (workers == 1) {
            if (!new Worker(script, roots, scriptArgs, claimed, false).run()) System.exit(1);
            System.out.flush();
            return;
        }

        List<Thread> threads = new ArrayList<>();
        boolean[] failed = new boolean[workers];
        for (int worker = 0; worker < workers; worker++) {
            int index = worker;
            Thread thread = new Thread(() -> failed[index] = !new Worker(script, roots, scriptArgs, claimed, true).run());
            threads.add(thread);
            thread.start();
        }
        for (Thread thread : threads) thread.join();
        System.out.flush();
        for (boolean one : failed) {
            if (one) System.exit(1);
        }
    }

    /** One environment and one interpreter: what a worker thread owns alone. */
    private static final class Worker {
        private final Path script;
        private final List<Path> roots;
        private final List<String> scriptArgs;
        private final Set<String> claimed;
        private final boolean shared;

        Worker(Path script, List<Path> roots, List<String> scriptArgs, Set<String> claimed, boolean shared) {
            this.script = script;
            this.roots = roots;
            this.scriptArgs = scriptArgs;
            this.claimed = claimed;
            this.shared = shared;
        }

        /** Runs the script. False when it raised an error, which it has already reported. */
        boolean run() {
            J2SEPlatform platform = J2SEPlatform.getInstance();
            KahluaTable env = platform.newEnvironment();
            KahluaThread thread = new KahluaThread(System.out, platform, env);
            // Project Zomboid's Kahlua checks which Java thread owns the interpreter; upstream has no such field.
            try {
                KahluaThread.class.getField("debugOwnerThread").set(thread, Thread.currentThread());
            } catch (NoSuchFieldException ignored) {
                // upstream Kahlua2
            } catch (IllegalAccessException e) {
                throw new RuntimeException(e);
            }
            KahluaTable loaded = platform.newTable();
            env.rawset("require", (JavaFunction) (frame, count) -> {
                String name = (String) frame.get(0);
                if (loaded.rawget(name) == null) {
                    Path file = null;
                    for (Path root : roots) {
                        Path candidate = root.resolve(name + ".lua").normalize();
                        if (candidate.startsWith(root) && Files.isRegularFile(candidate)) {
                            file = candidate;
                            break;
                        }
                    }
                    if (file == null) throw new RuntimeException("module not found: " + name);
                    Object value;
                    try {
                        value = runFile(thread, env, file);
                    } catch (RuntimeException e) {
                        throw e;
                    } catch (Exception e) {
                        throw new RuntimeException(e.getMessage(), e);
                    }
                    loaded.rawset(name, value == null ? Boolean.TRUE : value);
                }
                return frame.push(loaded.rawget(name));
            });
            KahluaTable argsTable = platform.newTable();
            for (int n = 0; n < scriptArgs.size(); n++) argsTable.rawset((double) (n + 1), scriptArgs.get(n));
            env.rawset("ARGS", argsTable);
            env.rawset("clock", (JavaFunction) (frame, count) -> frame.push(System.nanoTime() / 1e9));
            env.rawset("claim", (JavaFunction) (frame, count) -> {
                if (!shared) return frame.push(Boolean.TRUE);
                String name = String.valueOf(frame.get(0));
                return frame.push(claimed.add(name) ? Boolean.TRUE : Boolean.FALSE);
            });
            try {
                runFile(thread, env, script);
            } catch (Exception e) {
                System.out.println("REFERENCE ERROR " + e.getMessage());
                System.out.flush();
                return false;
            }
            return true;
        }
    }

    private static Object runFile(KahluaThread thread, KahluaTable env, Path file) throws Exception {
        String source = Files.readString(file, StandardCharsets.UTF_8);
        LuaClosure closure = LuaCompiler.loadstring(source, file.getFileName().toString(), env);
        // Project Zomboid's KahluaThread.pcall(Object) reads the length of a null argument array, so the
        // arguments are always passed, empty.
        Object[] result = thread.pcall(closure, new Object[0]);
        if (result.length == 0 || result[0] != Boolean.TRUE) {
            Object message = result.length > 1 ? result[1] : null;
            // KahluaThread.pcall: { FALSE, errorMessage, stackTrace, exception }.
            String trace = result.length > 2 && result[2] != null ? String.valueOf(result[2]) : "";
            throw new RuntimeException(message + (trace.isEmpty() ? "" : "\n" + trace));
        }
        return result.length > 1 ? result[1] : null;
    }
}
