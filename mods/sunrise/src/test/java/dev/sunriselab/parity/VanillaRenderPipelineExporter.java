package dev.sunriselab.parity;

import com.google.gson.Gson;
import com.mojang.blaze3d.pipeline.PipelineCache;
import com.mojang.blaze3d.pipeline.RenderPipeline;
import com.mojang.renderpearl.api.pipeline.PolygonMode;
import java.lang.reflect.Modifier;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.TreeSet;
import net.minecraft.client.renderer.pipeline.RenderPipelines;

/**
 * The built-in render pipeline locations, for mod registration. 26.4 has no required and optional
 * registries any more: it lists the pipelines it precompiles at startup
 * ({@code RenderPipelines.staticPipelinesToPrecompile}) beside its named constants. A wireframe
 * pipeline needs a device feature, so it is the "optional" kind; every other one is "required".
 */
public final class VanillaRenderPipelineExporter {
    public static void main(String[] args) throws Exception {
        var pipelines = new ArrayList<RenderPipeline>();
        RenderPipelines.staticPipelinesToPrecompile().map(PipelineCache.Key::pipeline).forEach(pipelines::add);
        for (var field : RenderPipelines.class.getFields()) {
            if (Modifier.isStatic(field.getModifiers()) && field.getType() == RenderPipeline.class) {
                pipelines.add((RenderPipeline) field.get(null));
            }
        }
        var required = new TreeSet<String>();
        var optional = new TreeSet<String>();
        for (var pipeline : pipelines) {
            (pipeline.getPolygonMode() == PolygonMode.WIREFRAME ? optional : required).add(pipeline.getLocation().toString());
        }
        // Map.of iterates in an order that changes from one JVM to the next; the file must not.
        var registries = new TreeMap<String, List<String>>(Map.of(
            "required", List.copyOf(required),
            "optional", List.copyOf(optional)
        ));
        Files.writeString(Path.of(args[0]), new Gson().toJson(registries));
    }
}
