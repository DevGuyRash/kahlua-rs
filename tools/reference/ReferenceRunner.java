import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import se.krka.kahlua.j2se.J2SEPlatform;
import se.krka.kahlua.luaj.compiler.LuaCompiler;
import se.krka.kahlua.vm.JavaFunction;
import se.krka.kahlua.vm.KahluaTable;
import se.krka.kahlua.vm.KahluaThread;
import se.krka.kahlua.vm.LuaClosure;

/**
 * Runs one Lua file in a real Kahlua (upstream Kahlua2 or Project Zomboid's, whichever is on the classpath), with the
 * same extra globals kahlua-rs's runner gives: {@code require} resolved against module roots, {@code ARGS},
 * {@code clock()} and {@code claim(name)} (always true: one worker). Its output is the reference kahlua-rs is
 * compared with.
 *
 * <p>Arguments: the script, then {@code --root DIR} any number of times, then {@code --} and the script's arguments.
 * Prints {@code REFERENCE ERROR <message>} and exits 1 when the script raises an error.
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

        J2SEPlatform platform = J2SEPlatform.getInstance();
        KahluaTable env = platform.newEnvironment();
        KahluaThread thread = new KahluaThread(System.out, platform, env);
        // Project Zomboid's Kahlua checks which Java thread owns the interpreter; upstream has no such field.
        try {
            KahluaThread.class.getField("debugOwnerThread").set(thread, Thread.currentThread());
        } catch (NoSuchFieldException ignored) {
            // upstream Kahlua2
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
                    value = run(thread, env, file);
                } catch (RuntimeException e) {
                    throw e;
                } catch (Exception e) {
                    throw new RuntimeException(e.getMessage(), e);
                }
                loaded.rawset(name, value == null ? Boolean.TRUE : value);
            }
            return frame.push(loaded.rawget(name));
        });
        KahluaTable scriptArgs = platform.newTable();
        for (int n = 1; i < args.length; i++, n++) scriptArgs.rawset((double) n, args[i]);
        env.rawset("ARGS", scriptArgs);
        env.rawset("clock", (JavaFunction) (frame, count) -> frame.push(System.nanoTime() / 1e9));
        env.rawset("claim", (JavaFunction) (frame, count) -> frame.push(Boolean.TRUE));
        try {
            run(thread, env, script);
        } catch (RuntimeException e) {
            System.out.println("REFERENCE ERROR " + e.getMessage());
            System.out.flush();
            System.exit(1);
        }
        System.out.flush();
    }

    private static Object run(KahluaThread thread, KahluaTable env, Path file) throws Exception {
        String source = Files.readString(file, StandardCharsets.UTF_8);
        LuaClosure closure = LuaCompiler.loadstring(source, file.getFileName().toString(), env);
        Object[] result = thread.pcall(closure);
        if (result.length == 0 || result[0] != Boolean.TRUE) {
            Object message = result.length > 1 ? result[1] : null;
            // KahluaThread.pcall: { FALSE, errorMessage, stackTrace, exception }.
            String trace = result.length > 2 && result[2] != null ? String.valueOf(result[2]) : "";
            throw new RuntimeException(message + (trace.isEmpty() ? "" : "\n" + trace));
        }
        return result.length > 1 ? result[1] : null;
    }
}
