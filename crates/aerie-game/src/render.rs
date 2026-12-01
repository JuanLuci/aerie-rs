//! The render order of spec client-08 as named pass hooks.
//!
//! The session decides which passes run and in what order; a renderer
//! implements [`RenderHooks`] and does the GPU work for each pass. Passes
//! that depend on settings (sun occlusion, shadows, the transparency
//! resolution, low-resolution point lights) are still called: the renderer
//! skips or adapts them.

/// One step of the frame's drawing, in the order the session runs them.
///
/// The discriminants follow that order; [`RenderPass::ALL`] lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RenderPass {
    /// Clear colour to opaque black, clear depth.
    Clear,
    /// Depth test with depth writes on, before the world.
    BeginWorld,
    // The world draw (spec client-10), in order.
    OcclusionQueryResults,
    /// Only when enabled.
    SunOcclusion,
    ReflectionMips,
    /// Only with shadows on.
    ShadowMap,
    FirstPersonItems,
    /// Animated blocks included.
    OpaqueNear,
    OpaqueFar,
    Entities,
    LinearDepth,
    DepthDownsample,
    EdgeDetection,
    DeferredSunShadow,
    Ssao,
    /// Blur of the deferred sun shadow and SSAO.
    ShadowAoBlur,
    /// Full or low resolution.
    PointLights,
    /// Mixes the point light result in.
    PointLightsMix,
    ApplyLighting,
    OpaqueParticles,
    /// Sun, moon, clouds, precipitation.
    SkyAndWeather,
    AlphaBlended,
    /// Order-independent transparency: prepass.
    TransparencyPrepass,
    /// Order-independent transparency: accumulation (quarter, half or
    /// full resolution).
    TransparencyAccumulate,
    TransparencyComposite,
    WorldText,
    Distortion,
    /// Disable blending, full viewport, before post-processing.
    EndWorld,
    // Post-processing.
    DepthOfField,
    Bloom,
    /// Combine, with FXAA.
    Combine,
    Taa,
    Blur,
    /// Depth test off, blending on; every frame.
    BeginScreenEffects,
    /// Full-screen screen effects; every frame.
    ScreenEffects,
    /// The 2D interface: its blend mode, depth test on, depth cleared,
    /// then the in-game UI layers.
    Interface,
}

impl RenderPass {
    /// Every pass in render order.
    pub const ALL: [RenderPass; 36] = [
        Self::Clear,
        Self::BeginWorld,
        Self::OcclusionQueryResults,
        Self::SunOcclusion,
        Self::ReflectionMips,
        Self::ShadowMap,
        Self::FirstPersonItems,
        Self::OpaqueNear,
        Self::OpaqueFar,
        Self::Entities,
        Self::LinearDepth,
        Self::DepthDownsample,
        Self::EdgeDetection,
        Self::DeferredSunShadow,
        Self::Ssao,
        Self::ShadowAoBlur,
        Self::PointLights,
        Self::PointLightsMix,
        Self::ApplyLighting,
        Self::OpaqueParticles,
        Self::SkyAndWeather,
        Self::AlphaBlended,
        Self::TransparencyPrepass,
        Self::TransparencyAccumulate,
        Self::TransparencyComposite,
        Self::WorldText,
        Self::Distortion,
        Self::EndWorld,
        Self::DepthOfField,
        Self::Bloom,
        Self::Combine,
        Self::Taa,
        Self::Blur,
        Self::BeginScreenEffects,
        Self::ScreenEffects,
        Self::Interface,
    ];

    /// The passes that need the frame's scene data: from
    /// [`RenderPass::BeginWorld`] to [`RenderPass::Blur`].
    pub fn scene() -> &'static [RenderPass] {
        static ALL: [RenderPass; 36] = RenderPass::ALL;
        let first = RenderPass::BeginWorld.index();
        &ALL[first..=RenderPass::Blur.index()]
    }

    /// The position in render order.
    pub fn index(self) -> usize {
        self as usize
    }

    /// A short name for overlays and logs.
    pub fn name(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::BeginWorld => "world begin",
            Self::OcclusionQueryResults => "occlusion results",
            Self::SunOcclusion => "sun occlusion",
            Self::ReflectionMips => "reflection mips",
            Self::ShadowMap => "shadow map",
            Self::FirstPersonItems => "first-person items",
            Self::OpaqueNear => "opaque near",
            Self::OpaqueFar => "opaque far",
            Self::Entities => "entities",
            Self::LinearDepth => "linear depth",
            Self::DepthDownsample => "depth downsample",
            Self::EdgeDetection => "edges",
            Self::DeferredSunShadow => "sun shadow",
            Self::Ssao => "ssao",
            Self::ShadowAoBlur => "shadow/ao blur",
            Self::PointLights => "point lights",
            Self::PointLightsMix => "point lights mix",
            Self::ApplyLighting => "lighting",
            Self::OpaqueParticles => "opaque particles",
            Self::SkyAndWeather => "sky and weather",
            Self::AlphaBlended => "alpha blended",
            Self::TransparencyPrepass => "oit prepass",
            Self::TransparencyAccumulate => "oit accumulate",
            Self::TransparencyComposite => "oit composite",
            Self::WorldText => "world text",
            Self::Distortion => "distortion",
            Self::EndWorld => "world end",
            Self::DepthOfField => "depth of field",
            Self::Bloom => "bloom",
            Self::Combine => "combine",
            Self::Taa => "taa",
            Self::Blur => "blur",
            Self::BeginScreenEffects => "screen effects begin",
            Self::ScreenEffects => "screen effects",
            Self::Interface => "interface",
        }
    }
}

/// What a renderer does for each pass. Every hook is a no-op by default.
pub trait RenderHooks {
    /// Runs one pass.
    fn pass(&mut self, pass: RenderPass) {
        let _ = pass;
    }
}

/// A renderer that draws nothing.
#[derive(Debug, Default)]
pub struct NoRender;

impl RenderHooks for NoRender {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_is_in_discriminant_order() {
        for (i, pass) in RenderPass::ALL.iter().enumerate() {
            assert_eq!(pass.index(), i, "{pass:?}");
        }
    }

    #[test]
    fn scene_passes_span_world_and_post() {
        assert_eq!(RenderPass::scene().first(), Some(&RenderPass::BeginWorld));
        assert_eq!(RenderPass::scene().last(), Some(&RenderPass::Blur));
    }
}
