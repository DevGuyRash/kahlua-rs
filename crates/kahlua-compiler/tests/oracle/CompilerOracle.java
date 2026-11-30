// Generates the Kahlua2 reference listings in this directory by running Kahlua2's own compiler on the JVM.
//
// Build Kahlua2 from its source (see the kahlua-rs notes on building the reference) and then:
//
//   javac -cp <kahlua-classes> -d <out> CompilerOracle.java
//   java -cp <out>:<kahlua-classes> CompilerOracle <this directory> <label>=<file> ...
//
// Each <label> gets a <label>.txt listing of the compiled prototype tree, or "E <message>" when Kahlua refuses
// the chunk, and a <label>.lbc holding Kahlua's own Prototype.dump of it. `tests/kahlua_reference.rs` compares
// those against this crate's output.
//
// The source is fed to the lexer one byte per char (ISO-8859-1). Kahlua collects a token's text in a byte[] and
// decodes it as UTF-8 at the end, so this feed is the one under which a non-ASCII character in a string literal
// survives, which is what this port does by holding UTF-16 units. Under the UTF-8 feed that a modern JVM's
// default charset gives LuaCompiler.loadstring, every non-ASCII character in a string literal becomes U+FFFD
// instead; kahlua-compiler's tests pin that difference separately.

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.InputStreamReader;
import java.io.Reader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;

import org.luaj.kahluafork.compiler.LexState;
import se.krka.kahlua.vm.Prototype;

public final class CompilerOracle {

    public static void main(String[] args) throws Exception {
        Path out = Paths.get(args[0]);
        Files.createDirectories(out);
        for (int i = 1; i < args.length; i++) {
            String spec = args[i];
            int eq = spec.indexOf('=');
            String label = spec.substring(0, eq);
            Path file = Paths.get(spec.substring(eq + 1));
            byte[] bytes = Files.readAllBytes(file);
            String name = "@" + label;
            StringBuilder sb = new StringBuilder();
            Path lbc = out.resolve(label + ".lbc");
            try {
                Prototype p = compile(bytes, name);
                listing(sb, p, "0");
                ByteArrayOutputStream baos = new ByteArrayOutputStream();
                p.dump(baos);
                Files.write(lbc, baos.toByteArray());
            } catch (Throwable e) {
                sb.setLength(0);
                sb.append("E ").append(e.getMessage()).append('\n');
                Files.deleteIfExists(lbc);
            }
            Files.write(out.resolve(label + ".txt"), sb.toString().getBytes(StandardCharsets.UTF_8));
            System.out.println(label);
        }
    }

    /**
     * The chunk as every Kahlua runner feeds it: the file read as UTF-8 text, and that text's own bytes read
     * back as UTF-8, which is what {@code LuaCompiler.loadstring} does ({@code source.getBytes("UTF-8")} into an
     * {@code InputStreamReader}). The lexer cuts each char it reads to a byte, so a non-ASCII character written
     * into a literal does not survive the round trip, and this oracle must take that path to show it.
     */
    private static Prototype compile(byte[] bytes, String name) throws Exception {
        String source = new String(bytes, StandardCharsets.UTF_8);
        Reader r = new InputStreamReader(new ByteArrayInputStream(source.getBytes(StandardCharsets.UTF_8)),
                StandardCharsets.UTF_8);
        int first = r.read();
        return LexState.compile(first, r, name, null);
    }

    private static void listing(StringBuilder sb, Prototype p, String path) {
        sb.append("F ").append(path).append('\n');
        sb.append("N ").append(escape(p.name)).append('\n');
        sb.append("H params=").append(p.numParams);
        sb.append(" vararg=").append(p.isVararg ? 1 : 0);
        sb.append(" upvals=").append(p.numUpvalues);
        sb.append(" stack=").append(p.maxStacksize);
        sb.append(" ncode=").append(p.code.length);
        sb.append(" nconst=").append(p.constants.length);
        sb.append(" nproto=").append(p.prototypes.length).append('\n');
        for (int i = 0; i < p.code.length; i++) {
            sb.append("I ").append(i).append(' ').append(p.lines[i]).append(' ');
            sb.append(Integer.toUnsignedString(p.code[i])).append('\n');
        }
        for (int i = 0; i < p.constants.length; i++) {
            Object k = p.constants[i];
            sb.append("K ").append(i).append(' ');
            if (k == null) {
                sb.append("nil");
            } else if (k instanceof Boolean) {
                sb.append("bool ").append(((Boolean) k).booleanValue() ? 1 : 0);
            } else if (k instanceof Double) {
                sb.append("num ");
                sb.append(Long.toHexString(Double.doubleToLongBits(((Double) k).doubleValue())));
            } else {
                String s = (String) k;
                sb.append("str ").append(s.length());
                for (int j = 0; j < s.length(); j++) {
                    sb.append(' ').append(Integer.toHexString(s.charAt(j)));
                }
            }
            sb.append('\n');
        }
        for (int i = 0; i < p.prototypes.length; i++) {
            listing(sb, p.prototypes[i], path + "." + i);
        }
    }

    private static String escape(String s) {
        if (s == null) {
            return "<null>";
        }
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c >= ' ' && c < 127 && c != '\\') {
                sb.append(c);
            } else {
                sb.append("\\u").append(String.format("%04x", (int) c));
            }
        }
        return sb.toString();
    }
}
