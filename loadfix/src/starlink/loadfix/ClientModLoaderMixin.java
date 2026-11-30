package starlink.loadfix;

import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executor;
import java.util.concurrent.atomic.AtomicBoolean;
import net.minecraft.server.packs.resources.PreparableReloadListener;
import net.minecraft.server.packs.resources.ResourceManager;
import net.minecraft.util.profiling.ProfilerFiller;
import net.neoforged.neoforge.client.loading.ClientModLoader;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * NeoForge 1.21.1 runs mod setup from a resource-reload listener and only guards it with
 * loadingComplete, which is set after setup ends. A second reload started during startup
 * runs setup again, and mods that can't be set up twice crash at random:
 * "Key already registered creativecore", "duplicate packet channel used: xaeroworldmap:main".
 * This lets only the first reload do mod loading; reloads after loading behave as before.
 */
@Mixin(ClientModLoader.class)
public abstract class ClientModLoaderMixin {
    @Shadow
    private static boolean loadingComplete;

    @Unique
    private static final AtomicBoolean starlink$started = new AtomicBoolean();

    @Inject(method = "onResourceReload", at = @At("HEAD"), cancellable = true)
    private static void starlink$once(PreparableReloadListener.PreparationBarrier stage, ResourceManager resources,
            ProfilerFiller prepare, ProfilerFiller execute, Executor async, Executor sync,
            CallbackInfoReturnable<CompletableFuture<Void>> cir) {
        if (!starlink$started.compareAndSet(false, true) && !loadingComplete) {
            System.out.println("[starlink-loadfix] skipped mod loading for an overlapping resource reload");
            cir.setReturnValue(stage.wait(null));
        }
    }
}
