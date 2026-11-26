use re_web::browser;

/// Device tiers `re_renderer` distinguishes.
///
/// To reduce complexity, we rarely do fine-grained feature checks,
/// but instead support set of features, each a superset of the next.
///
/// Tiers are sorted from lowest to highest. Certain tiers may not be possible on a given machine/setup,
/// but choosing lower tiers is always possible.
/// Tiers may loosely relate to quality settings, but their primary function is an easier way to
/// do bundle feature *support* checks.
///
/// See also `global_bindings.wgsl`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceCapabilityTier {
    /// Limited feature support as provided by WebGL and some OpenGL drivers.
    ///
    /// On desktop this happens typically with GLES 2 & OpenGL 3.x, as well as some OpenGL 4.x drivers
    /// with lack of key rendering abilities.
    ///
    /// In theory this path can also be hit on Vulkan & Metal drivers, but this is exceedingly rare.
    Limited = 0,

    /// Full support of WebGPU spec without additional feature requirements.
    ///
    /// Expecting to run either in a stable WebGPU implementation.
    /// I.e. either natively with Vulkan/Metal or in a browser with WebGPU support.
    FullWebGpuSupport = 1,
    // Run natively with Vulkan/Metal and require additional features.
    //HighEnd
}

impl std::fmt::Display for DeviceCapabilityTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Limited => "limited",
            Self::FullWebGpuSupport => "full_webgpu_support",
        })
    }
}

impl DeviceCapabilityTier {
    /// Whether the current device tier supports sampling from textures with a sample count higher than 1.
    pub fn support_sampling_msaa_texture(&self) -> bool {
        match self {
            Self::Limited => false,
            Self::FullWebGpuSupport => true,
        }
    }

    /// Whether the current device tier supports reading back depth textures.
    ///
    /// If this returns false, we first have to create a copy of the depth buffer by rendering depth to a different texture.
    pub fn support_depth_readback(&self) -> bool {
        match self {
            Self::Limited => false,
            Self::FullWebGpuSupport => true,
        }
    }

    pub fn support_bgra_textures(&self) -> bool {
        match self {
            // TODO(gfx-rs/wgpu#3583): Incorrectly reported by wgpu right now.
            // GLES2 does not support BGRA textures!
            Self::Limited => false,
            Self::FullWebGpuSupport => true,
        }
    }

    /// Downlevel features required by the given tier.
    pub fn required_downlevel_capabilities(&self) -> wgpu::DownlevelCapabilities {
        wgpu::DownlevelCapabilities {
            flags: match self {
                Self::Limited => wgpu::DownlevelFlags::empty(),
                // Require fully WebGPU compliance for the native tier.
                Self::FullWebGpuSupport => {
                    // Turn a blind eye on a few features that are missing as of writing in WSL even with latest Vulkan drivers.
                    // Pretend we still have full WebGPU support anyways.
                    wgpu::DownlevelFlags::compliant()
                        // Lacking `SURFACE_VIEW_FORMATS` means we can't set the format of views on surface textures
                        // (the result of `get_current_texture`).
                        // And the surface won't tell us which formats are supported.
                        // We avoid doing anything wonky with surfaces anyways, so we won't hit this.
                        .intersection(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS.complement())
                        // Lacking `FULL_DRAW_INDEX_UINT32` means that vertex indices above 2^24-1 are invalid.
                        // I.e. we can only draw with about 16.8mio vertices per mesh.
                        // Typically we don't reach this limit.
                        //
                        // This can happen if…
                        // * OpenGL: `GL_MAX_ELEMENT_INDEX` reports a value lower than `std::u32::MAX`
                        // * Vulkan: `VkPhysicalDeviceLimits::fullDrawIndexUint32` is false.
                        // The consequence of exceeding this limit seems to be undefined.
                        .intersection(wgpu::DownlevelFlags::FULL_DRAW_INDEX_UINT32.complement())
                }
            },
            limits: Default::default(), // unused so far both here and in wgpu as of writing.

            // Sm3 is missing a lot of features and even has an instruction count limit.
            // Sm4 is missing storage images and other minor features.
            // Sm5 is WebGPU compliant
            shader_model: wgpu::ShaderModel::Sm4,
        }
    }

    /// Required features for the given device tier.
    #[expect(clippy::unused_self)]
    pub fn features(&self) -> wgpu::Features {
        wgpu::Features::empty()
    }

    /// Check whether the given downlevel caps are sufficient for this tier.
    pub fn check_required_downlevel_capabilities(
        &self,
        downlevel_caps: &wgpu::DownlevelCapabilities,
    ) -> Result<(), InsufficientDeviceCapabilities> {
        let required_downlevel_caps_webgpu = self.required_downlevel_capabilities();

        if downlevel_caps.shader_model < required_downlevel_caps_webgpu.shader_model {
            Err(InsufficientDeviceCapabilities::TooLowShaderModel {
                required: required_downlevel_caps_webgpu.shader_model,
                actual: downlevel_caps.shader_model,
            })
        } else if downlevel_caps
            .flags
            .contains(required_downlevel_caps_webgpu.flags)
        {
            Ok(())
        } else {
            Err(InsufficientDeviceCapabilities::MissingCapabilitiesFlags {
                required: required_downlevel_caps_webgpu.flags,
                actual: downlevel_caps.flags,
            })
        }
    }
}

#[derive(thiserror::Error, Clone, Debug, PartialEq, Eq)]
pub enum InsufficientDeviceCapabilities {
    #[error(
        "Adapter does not support the minimum shader model required. Supported is {actual:?} but required is {required:?}."
    )]
    TooLowShaderModel {
        required: wgpu::ShaderModel,
        actual: wgpu::ShaderModel,
    },

    #[error(
        "Adapter does not have all the required capability flags required. Supported are {actual:?} but required are {required:?}."
    )]
    MissingCapabilitiesFlags {
        required: wgpu::DownlevelFlags,
        actual: wgpu::DownlevelFlags,
    },

    #[error("Adapter does not support drawing to texture format {format:?}")]
    CantDrawToTexture { format: wgpu::TextureFormat },
}

/// Capabilities of a given device.
///
/// Generally, this is a higher level interpretation of [`wgpu::Limits`] & [`wgpu::Features`].
///
/// We're trying to keep the number of fields in this struct to a minimum and associate
/// as many as possible capabilities with the device tier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceCaps {
    pub tier: DeviceCapabilityTier,

    /// Maximum texture dimension in pixels in both width and height.
    ///
    /// Since this has a direct effect on the image sizes & screen resolution a user can use, we always pick the highest possible.
    pub max_texture_dimension2d: u32,

    /// Maximum texture dimension in voxels along all three axes of a 3D texture.
    ///
    /// This limits the size of volumes (e.g. 3D scans) a user can upload, so we always pick the highest possible.
    /// Note that the WebGPU minimum of 2048 is a lot lower than [`Self::max_texture_dimension2d`].
    pub max_texture_dimension3d: u32,

    /// Maximum buffer size in bytes.
    ///
    /// Since this has a direct effect on how much data a user can wrangle on the gpu, we always pick the highest possible.
    pub max_buffer_size: u64,
}

impl DeviceCaps {
    /// Picks the highest possible tier for a given adapter, but doesn't validate that all the capabilities needed are there.
    ///
    /// This is really only needed for generating a device descriptor for [`Self::device_descriptor`].
    /// See also use of `egui_wgpu::WgpuSetup::CreateNew`
    pub fn from_adapter_without_validation(adapter: &wgpu::Adapter) -> Self {
        let downlevel_caps = adapter.get_downlevel_capabilities();

        // Note that non-GL backend doesn't automatically mean we support all downlevel flags.
        // (practically that's only the case for a handful of Vulkan/Metal devices and even so that's rare.
        // Practically all issues are with GL)
        let tier = if DeviceCapabilityTier::FullWebGpuSupport
            .check_required_downlevel_capabilities(&downlevel_caps)
            .is_ok()
        {
            // We pass the WebGPU min-spec!
            DeviceCapabilityTier::FullWebGpuSupport
        } else {
            DeviceCapabilityTier::Limited
        };

        let limits = adapter.limits();

        Self {
            tier,
            max_texture_dimension2d: limits.max_texture_dimension_2d,
            max_texture_dimension3d: limits.max_texture_dimension_3d,
            max_buffer_size: limits.max_buffer_size,
        }
    }

    /// Picks and validates the highest possible tier for a given adapter without logging warnings.
    fn check_adapter_capabilities(
        adapter: &wgpu::Adapter,
    ) -> Result<Self, InsufficientDeviceCapabilities> {
        let caps = Self::from_adapter_without_validation(adapter);
        let downlevel_caps = adapter.get_downlevel_capabilities();
        caps.tier
            .check_required_downlevel_capabilities(&downlevel_caps)?;

        if caps.tier == DeviceCapabilityTier::Limited
            // Check texture format support. If `WEBGPU_TEXTURE_FORMAT_SUPPORT` is enabled, we're generally fine.
            // This is an implicit requirement for the WebGPU tier and above.
            && !downlevel_caps
                .flags
                .contains(wgpu::DownlevelFlags::WEBGPU_TEXTURE_FORMAT_SUPPORT)
        {
            // Otherwise, make sure some basic formats are supported for drawing.
            // This is far from an exhaustive list, but it's a good sanity check for formats that may be missing.
            let formats_required_for_drawing = [
                crate::ViewBuilder::MAIN_TARGET_COLOR_FORMAT,
                // R32f has previously observed being missing on old OpenGL drivers and was fixed by updating the driver.
                // https://github.com/rerun-io/rerun/issues/8466
                // We use this as a fallback when depth readback is not support, but making this a general requirement
                // seems wise as this is a great litmus test for potato drivers.
                wgpu::TextureFormat::R32Float,
                // The picking layer format is an integer texture. Might be slightly more challenging for some backends.
                crate::PickingLayerProcessor::PICKING_LAYER_FORMAT,
            ];

            for format in formats_required_for_drawing {
                if !adapter
                    .get_texture_format_features(format)
                    .allowed_usages
                    .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
                {
                    return Err(InsufficientDeviceCapabilities::CantDrawToTexture { format });
                }
            }
        }

        Ok(caps)
    }

    /// Picks the highest possible tier for a given adapter.
    ///
    /// Note that it is always possible to pick a lower tier!
    pub fn from_adapter(adapter: &wgpu::Adapter) -> Result<Self, InsufficientDeviceCapabilities> {
        let caps = Self::check_adapter_capabilities(adapter)?;

        if caps.tier == DeviceCapabilityTier::Limited {
            // Alright, this should still basically work.
            // This is really old though, so if we're not doing WebGL where this is kinda expected, let's issue a warning
            // in order to let the user know that they might be in trouble.
            //
            // In the long run we'd like WebGPU to be our minspec!
            // To learn more about the WebGPU minspec check:
            // * https://github.com/gpuweb/gpuweb/issues/1069
            // * https://www.w3.org/TR/webgpu/#adapter-capability-guarantees
            // * https://www.w3.org/TR/webgpu/#limits
            // This is roughly everything post 2014, so still VERY generous.
            //
            // It's much more likely we end up in here because of…
            // * older software rasterizer
            // * old/missing driver
            // * some VM/container setup with limited graphics capabilities.
            //
            // That's a lot of murky information, so let's keep the actual message crisp for now.
            #[cfg(not(web))]
            re_log::warn!(
                "Running on a GPU/graphics driver with very limited abilitites. Consider updating your driver."
            );
        }

        Ok(caps)
    }

    /// Wgpu limits required by the given device tier.
    pub fn limits(&self) -> wgpu::Limits {
        wgpu::Limits {
            max_texture_dimension_2d: self.max_texture_dimension2d,
            // The webgl2 downlevel default is a mere 256, which is far too small for e.g. a 3D scan.
            max_texture_dimension_3d: self.max_texture_dimension3d,
            max_buffer_size: self.max_buffer_size,
            ..wgpu::Limits::downlevel_webgl2_defaults()
        }
    }

    /// Device descriptor compatible with the given device tier.
    pub fn device_descriptor(&self) -> wgpu::DeviceDescriptor<'static> {
        wgpu::DeviceDescriptor {
            label: Some("re_renderer device"),
            required_features: self.tier.features(),
            required_limits: self.limits(),
            ..Default::default()
        }
    }
}

/// Returns an instance descriptor with settings preferred by `re_renderer`.
///
/// `re_renderer` should work fine with any instance descriptor, but those are the settings we generally assume.
pub fn instance_descriptor(force_backend: Option<&str>) -> wgpu::InstanceDescriptor {
    let supported_backends_str = wgpu::Instance::enabled_backend_features()
        .iter()
        .filter_map(|b| match b {
            wgpu::Backends::VULKAN => Some("vulkan"),
            wgpu::Backends::METAL => Some("metal"),
            wgpu::Backends::DX12 => Some("dx12"),
            wgpu::Backends::GL => Some("gl"),
            wgpu::Backends::BROWSER_WEBGPU => Some("webgpu"),

            #[expect(clippy::match_same_arms)]
            wgpu::Backends::NOOP => None, // Don't offer this even if it shows up (it shouldn't).
            _ => None, // Flag combinations shouldn't show up here.
        })
        .collect::<Vec<_>>()
        .join(", ");

    let backends = if let Some(force_backend) = force_backend {
        if let Some(backend) = parse_graphics_backend(force_backend) {
            if let Err(err) = validate_graphics_backend_applicability(backend) {
                re_log::error!(
                    "Failed to force rendering backend parsed from {force_backend:?}: {err} \
                    Supported on this platform are: {supported_backends_str}."
                );
                default_backends()
            } else {
                re_log::info!("Forcing graphics backend to {backend:?}.");
                backend.into()
            }
        } else {
            re_log::error!(
                "Failed to parse rendering backend string {force_backend:?}. \
                Supported on this platform are: {supported_backends_str}."
            );
            default_backends()
        }
    } else {
        default_backends()
    };

    wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::default()
            // Allow adapters that aren't compliant with the backend they're implementing.
            // A concrete example of this is the latest Vulkan drivers on WSL which (as of writing)
            // advertise themselves as not being Vulkan compliant but work fine for the most part.
            //
            // In the future we might consider enabling this _only_ for WSL as this might otherwise
            // cause us to run with arbitrary development versions of drivers.
            // (then again, if a user has such a driver they likely *want* us to run with it anyways!)
            .union(wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER),
        memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
        backend_options: wgpu::BackendOptions::default(),
        display: None, // Needs to be filled out later.
    }
    // Allow manipulation of all options via environment variables.
    .with_env()
}

/// Returns an instance descriptor that is suitable for testing.
pub fn testing_instance_descriptor() -> wgpu::InstanceDescriptor {
    // We don't test on GL & DX12 right now (and don't want to do so by mistake!).
    // Several reasons for this:
    // * our CI is setup to draw with native Mac & lavapipe
    // * we generally prefer Vulkan over DX12 on Windows since it reduces the
    //   number of backends and wgpu's DX12 backend isn't as far along as of writing.
    // * we don't want to use the GL backend here since we regard it as a fallback only
    //   (TODO(andreas): Ideally we'd test that as well to check it is well-behaved,
    //   but for now we only want to have a look at the happy path)
    let backends = wgpu::Backends::VULKAN | wgpu::Backends::METAL;

    let flags = (
        wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER | wgpu::InstanceFlags::VALIDATION
        // TODO(andreas): GPU based validation layer sounds like a great idea,
        // but as of writing this makes tests crash on my Windows machine!
        // It looks like the crash is in the Vulkan/Nvidia driver, but further investigation is needed.
        // | wgpu::InstanceFlags::GPU_BASED_VALIDATION
    )
        .with_env(); // Allow overwriting flags via env vars.

    wgpu::InstanceDescriptor {
        backends,
        flags,
        ..instance_descriptor(None)
    }
}

/// Selects an adapter for testing, preferring software rendering if available.
///
/// Panics if no adapter was found.
#[cfg(native)]
pub async fn select_testing_adapter(instance: &wgpu::Instance) -> wgpu::Adapter {
    let mut adapters = instance.enumerate_adapters(wgpu::Backends::all()).await;
    assert!(!adapters.is_empty(), "No graphics adapter found!");

    re_log::info!("Found the following graphics adapters:");
    for adapter in &adapters {
        re_log::info!("* {}", crate::adapter_info_summary(&adapter.get_info()));
    }

    // Adapters are already sorted by preferred backend by wgpu, but let's be explicit.
    adapters.sort_by_key(|a| match a.get_info().backend {
        wgpu::Backend::Metal => 0,
        wgpu::Backend::Vulkan => 1,
        wgpu::Backend::Dx12 => 2,
        wgpu::Backend::Gl => 4,
        wgpu::Backend::BrowserWebGpu => 6,
        wgpu::Backend::Noop => 7,
    });

    // Prefer CPU adapters, otherwise if we can't, prefer discrete GPU over integrated GPU.
    adapters.sort_by_key(|a| match a.get_info().device_type {
        wgpu::DeviceType::Cpu => 0, // CPU is the best for our purposes!
        wgpu::DeviceType::DiscreteGpu => 1,
        wgpu::DeviceType::Other
        | wgpu::DeviceType::IntegratedGpu
        | wgpu::DeviceType::VirtualGpu => 2,
    });

    let adapter = adapters.remove(0);
    re_log::info!("Picked adapter: {:?}", adapter.get_info());

    adapter
}

/// Why a graphics adapter was skipped during [`select_adapter`].
#[derive(thiserror::Error, Clone, Debug, PartialEq, Eq)]
pub enum AdapterRejectionReason {
    /// The adapter's name did not match the requested substring filter.
    #[error("name does not match filter {filter:?}")]
    NameFilterMismatch {
        /// Case-insensitive substring that the adapter name had to contain.
        filter: String,
    },

    /// The adapter cannot present to the target window surface.
    #[error("not compatible with the window's render surface")]
    IncompatibleWithSurface,

    /// The adapter does not meet `re_renderer`'s minimum capability requirements.
    #[error("{0}")]
    InsufficientCapabilities(#[from] InsufficientDeviceCapabilities),
}

/// Evaluation outcome for a single enumerated graphics adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterSelectionStatus {
    /// This adapter was chosen.
    Selected,

    /// This adapter was viable, but another adapter ranked higher.
    NotSelectedLowerPriority,

    /// This adapter could not be used.
    Rejected(AdapterRejectionReason),
}

/// One enumerated graphics adapter together with why it was chosen or skipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvaluatedAdapter {
    /// Metadata reported by `wgpu` for this adapter.
    pub info: wgpu::AdapterInfo,

    /// Outcome of evaluating this adapter during selection.
    pub status: AdapterSelectionStatus,
}

/// Structured summary of all enumerated graphics adapters and the selection decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterSelectionReport {
    /// The backends that were queried when enumerating adapters.
    pub enabled_backends: wgpu::Backends,

    /// Optional case-insensitive substring filter applied to adapter names.
    pub adapter_name_filter: Option<String>,

    /// Every enumerated adapter and its selection outcome.
    ///
    /// Ordered with the selected adapter first (if any), followed by lower-priority viable
    /// adapters in priority order, followed by rejected adapters.
    pub adapters: Vec<EvaluatedAdapter>,
}

impl std::fmt::Display for AdapterSelectionReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Evaluated {} graphics {} (enabled backends: {:?}",
            self.adapters.len(),
            if self.adapters.len() == 1 {
                "adapter"
            } else {
                "adapters"
            },
            self.enabled_backends,
        )?;
        if let Some(filter) = &self.adapter_name_filter {
            write!(f, ", name filter: {filter:?}")?;
        }
        write!(f, "):")?;

        for entry in &self.adapters {
            let summary = crate::adapter_info_summary(&entry.info);
            match &entry.status {
                AdapterSelectionStatus::Selected => {
                    write!(f, "\n* [picked] {summary}")?;
                }
                AdapterSelectionStatus::NotSelectedLowerPriority => {
                    write!(f, "\n* [viable, lower priority] {summary}")?;
                }
                AdapterSelectionStatus::Rejected(reason) => {
                    write!(f, "\n* [skipped: {reason}] {summary}")?;
                }
            }
        }

        Ok(())
    }
}

/// Why [`select_adapter`] found no usable graphics adapter.
#[derive(thiserror::Error, Debug)]
pub enum SelectAdapterError {
    /// No adapter exists for the enabled backends.
    #[error(
        "No graphics adapter was found for the enabled graphics backends ({enabled_backends:?})"
    )]
    NoAdapter {
        /// The backends that were searched.
        enabled_backends: wgpu::Backends,
    },

    /// At least one adapter was enumerated, but none met all requirements.
    #[error("No suitable graphics adapter was found.\n{report}")]
    NoSuitableAdapter {
        /// Details on every enumerated adapter and why each was skipped.
        report: Box<AdapterSelectionReport>,
    },
}

struct AdapterCandidate {
    info: wgpu::AdapterInfo,
    surface_compatible: bool,
    capabilities_result: Result<(), InsufficientDeviceCapabilities>,
}

fn adapter_priority(info: &wgpu::AdapterInfo) -> (u8, u8) {
    // Prefer hardware adapters over virtual/software ones.
    let device_type_priority = match info.device_type {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::Other | wgpu::DeviceType::VirtualGpu => 2,
        wgpu::DeviceType::Cpu => 3,
    };

    // Adapters are already sorted by preferred backend by wgpu, but let's be explicit.
    let backend_priority = match info.backend {
        wgpu::Backend::Metal => 0,
        wgpu::Backend::Vulkan => 1,
        wgpu::Backend::Dx12 => 2,
        wgpu::Backend::Gl => 4,
        wgpu::Backend::BrowserWebGpu => 6,
        wgpu::Backend::Noop => 7,
    };

    (device_type_priority, backend_priority)
}

fn normalize_adapter_name_filter(filter: Option<&str>) -> Option<String> {
    filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn evaluate_adapter_candidates(
    candidates: Vec<AdapterCandidate>,
    enabled_backends: wgpu::Backends,
    adapter_name_filter: Option<&str>,
) -> (Option<usize>, AdapterSelectionReport) {
    let normalized_filter = normalize_adapter_name_filter(adapter_name_filter);
    let lowercase_filter = normalized_filter.as_deref().map(str::to_lowercase);

    let mut viable: Vec<(usize, wgpu::AdapterInfo)> = Vec::new();
    let mut rejected: Vec<EvaluatedAdapter> = Vec::new();

    for (index, candidate) in candidates.into_iter().enumerate() {
        if let (Some(filter), Some(filter_lower)) = (&normalized_filter, &lowercase_filter)
            && !candidate.info.name.to_lowercase().contains(filter_lower)
        {
            rejected.push(EvaluatedAdapter {
                info: candidate.info,
                status: AdapterSelectionStatus::Rejected(
                    AdapterRejectionReason::NameFilterMismatch {
                        filter: filter.clone(),
                    },
                ),
            });
            continue;
        }

        if !candidate.surface_compatible {
            rejected.push(EvaluatedAdapter {
                info: candidate.info,
                status: AdapterSelectionStatus::Rejected(
                    AdapterRejectionReason::IncompatibleWithSurface,
                ),
            });
            continue;
        }

        if let Err(err) = candidate.capabilities_result {
            rejected.push(EvaluatedAdapter {
                info: candidate.info,
                status: AdapterSelectionStatus::Rejected(
                    AdapterRejectionReason::InsufficientCapabilities(err),
                ),
            });
            continue;
        }

        viable.push((index, candidate.info));
    }

    viable.sort_by_key(|(_, info)| adapter_priority(info));

    let mut evaluated = Vec::with_capacity(viable.len() + rejected.len());
    let mut selected_index = None;
    for (rank, (index, info)) in viable.into_iter().enumerate() {
        let status = if rank == 0 {
            selected_index = Some(index);
            AdapterSelectionStatus::Selected
        } else {
            AdapterSelectionStatus::NotSelectedLowerPriority
        };
        evaluated.push(EvaluatedAdapter { info, status });
    }
    evaluated.extend(rejected);

    let report = AdapterSelectionReport {
        enabled_backends,
        adapter_name_filter: normalized_filter,
        adapters: evaluated,
    };

    (selected_index, report)
}

/// Tries to select a graphics adapter and returns a structured report describing every enumerated
/// adapter and why it was chosen or skipped.
///
/// If `adapter_name_filter` is `Some` and non-empty, only adapters whose name contains it
/// (case-insensitively) are considered viable.
pub fn select_adapter_with_report(
    adapters: &[wgpu::Adapter],
    enabled_backends: wgpu::Backends,
    surface: Option<&wgpu::Surface<'_>>,
    adapter_name_filter: Option<&str>,
) -> Result<(wgpu::Adapter, AdapterSelectionReport), SelectAdapterError> {
    if adapters.is_empty() {
        return Err(SelectAdapterError::NoAdapter { enabled_backends });
    }

    let candidates = adapters
        .iter()
        .map(|adapter| {
            let surface_compatible =
                surface.is_none_or(|surface| !surface.get_capabilities(adapter).formats.is_empty());
            let capabilities_result = if surface_compatible {
                DeviceCaps::check_adapter_capabilities(adapter).map(|_| ())
            } else {
                Ok(())
            };
            AdapterCandidate {
                info: adapter.get_info(),
                surface_compatible,
                capabilities_result,
            }
        })
        .collect();

    let (selected_index, report) =
        evaluate_adapter_candidates(candidates, enabled_backends, adapter_name_filter);

    let Some(adapter) = selected_index.and_then(|idx| adapters.get(idx)).cloned() else {
        return Err(SelectAdapterError::NoSuitableAdapter {
            report: Box::new(report),
        });
    };

    Ok((adapter, report))
}

/// Tries to select an adapter, logging all enumerated adapters and why skipped ones were rejected.
///
/// Honors `WGPU_ADAPTER_NAME` as a case-insensitive substring filter on adapter names.
pub fn select_adapter(
    adapters: &[wgpu::Adapter],
    enabled_backends: wgpu::Backends,
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<wgpu::Adapter, SelectAdapterError> {
    let adapter_name_filter = std::env::var("WGPU_ADAPTER_NAME").ok();
    let (adapter, report) = select_adapter_with_report(
        adapters,
        enabled_backends,
        surface,
        adapter_name_filter.as_deref(),
    )?;
    re_log::debug!("{report}");
    Ok(adapter)
}

/// Backends that are officially supported by `re_renderer`.
///
/// Other backend might work as well, but lack of support isn't regarded as a bug.
pub fn default_backends() -> wgpu::Backends {
    if cfg!(native) {
        // Native: Everything but DX12
        // * Wgpu's DX12 impl isn't in a great shape yet and there's now reason to add more variation
        //   when we can just use Vulkan
        //   So far, the main reason against it would be that some Windows VMs only provide DX12 drivers,
        //   observed with Parallels on Apple Silicon. In the future we might want to reconsider
        //   based on surface/presentation support which may be better with DX12.
        // * We'd like to exclude GL, but on Linux this can be a very useful fallback for users with
        //   with old hardware or bad/missing drivers. Wgpu automatically prefers Vulkan over GL when possible.
        //
        // For changing the backend we use standard wgpu env var, i.e. WGPU_BACKEND.
        wgpu::Backends::from_env()
            .unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::GL)
    } else if browser::is_chromium() {
        // Chromium based browsers (Chrome, Edge, Brave, etc.) work already really well with WebGPU!
        wgpu::Backends::GL | wgpu::Backends::BROWSER_WEBGPU
    } else if browser::is_firefox() {
        // TODO(#11009): Fix videos on WebGPU Firefox
        wgpu::Backends::GL
    } else if browser::is_webkit() {
        // TODO(#12788): Safari WebGPU broken on 26.4 (3D content fails to render) and 27.2
        // As per https://github.com/rerun-io/reality/pull/5094 we have a workaround in, but we haven't done sufficient testing yet,
        // also we'd need to lint against this workaround being applies to all usages of `mat4x3`
        // At least [the bug in question above](https://bugs.webkit.org/show_bug.cgi?id=320443) has been fixed in the 626 WebKit line (starting with 626.1.1).
        // However, Safari 27.2 (which is recent as of writing) is on 625.2.8.11.9, a different release branch.
        wgpu::Backends::GL
    } else {
        // Unknown browser, WebGL is a safer bet.
        wgpu::Backends::GL
    }
}

/// Generous parsing of a graphics backend string.
pub fn parse_graphics_backend(backend: &str) -> Option<wgpu::Backend> {
    match backend.to_lowercase().as_str() {
        // "vulcan" is a common typo that we just swallow. We know what you mean ;)
        "vulcan" | "vulkan" | "vk" => Some(wgpu::Backend::Vulkan),

        "metal" | "apple" | "mtl" => Some(wgpu::Backend::Metal),

        "dx12" | "dx" | "d3d" | "d3d12" | "directx" => Some(wgpu::Backend::Dx12),

        // We don't want to lie - e.g. `webgl1` should not work!
        // This means that `gles`/`gles3` stretches it a bit, but it's still close enough.
        // Similarly, we accept both `webgl` & `opengl` on each desktop & web.
        // This is a bit dubious but also too much hassle to forbid.
        "webgl2" | "webgl" | "opengl" | "gles" | "gles3" | "gl" => Some(wgpu::Backend::Gl),

        "browserwebgpu" | "webgpu" => Some(wgpu::Backend::BrowserWebGpu),

        _ => None,
    }
}

/// Validates that the given backend is applicable for the current build.
///
/// This is meant as a sanity check of first resort.
/// There are still many other reasons why a backend may not work on a given platform/build combination.
pub fn validate_graphics_backend_applicability(backend: wgpu::Backend) -> Result<(), &'static str> {
    match backend {
        wgpu::Backend::Noop => {
            // This should never happen.
            return Err("Cannot run with empty backend.");
        }
        wgpu::Backend::Vulkan => {
            // Through emulation and build configs Vulkan may work everywhere except the web.
            if cfg!(target_arch = "wasm32") {
                return Err("Can only run with WebGL or WebGPU on the web.");
            }
        }
        wgpu::Backend::Metal => {
            if cfg!(target_arch = "wasm32") {
                return Err("Can only run with WebGL or WebGPU on the web.");
            }
            if cfg!(target_os = "linux") || cfg!(target_os = "windows") {
                return Err("Cannot run with DX12 backend on Linux & Windows.");
            }
        }
        wgpu::Backend::Dx12 => {
            // We don't have DX12 enabled right now, but someone could.
            // TODO(gfx-rs/wgpu#5166): But if we get this wrong we might crash.
            // TODO(gfx-rs/wgpu#5167): And we also can't query the config.
            return Err("DX12 backend is currently not supported.");
        }
        wgpu::Backend::Gl => {
            // Using Angle Mac might actually run GL, but we don't enable this.
            // TODO(gfx-rs/wgpu#5166): But if we get this wrong we might crash.
            // TODO(gfx-rs/wgpu#5167): And we also can't query the config.
            if cfg!(target_os = "macos") {
                return Err("Cannot run with GL backend on Mac.");
            }
        }
        wgpu::Backend::BrowserWebGpu => {
            if !cfg!(target_arch = "wasm32") {
                return Err("Cannot run with WebGPU backend on native application.");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_adapter_info(
        name: &str,
        device_type: wgpu::DeviceType,
        backend: wgpu::Backend,
    ) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.to_owned(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        }
    }

    #[test]
    fn select_adapter_ranks_by_device_type_then_backend() {
        let candidates = vec![
            AdapterCandidate {
                info: test_adapter_info("llvmpipe", wgpu::DeviceType::Cpu, wgpu::Backend::Vulkan),
                surface_compatible: true,
                capabilities_result: Ok(()),
            },
            AdapterCandidate {
                info: test_adapter_info(
                    "Intel UHD",
                    wgpu::DeviceType::IntegratedGpu,
                    wgpu::Backend::Vulkan,
                ),
                surface_compatible: true,
                capabilities_result: Ok(()),
            },
            AdapterCandidate {
                info: test_adapter_info(
                    "RTX 4090 GL",
                    wgpu::DeviceType::DiscreteGpu,
                    wgpu::Backend::Gl,
                ),
                surface_compatible: true,
                capabilities_result: Ok(()),
            },
            AdapterCandidate {
                info: test_adapter_info(
                    "RTX 4090 Vulkan",
                    wgpu::DeviceType::DiscreteGpu,
                    wgpu::Backend::Vulkan,
                ),
                surface_compatible: true,
                capabilities_result: Ok(()),
            },
        ];

        let (selected, report) = evaluate_adapter_candidates(
            candidates,
            wgpu::Backends::VULKAN | wgpu::Backends::GL,
            None,
        );

        assert_eq!(selected, Some(3));
        assert_eq!(report.adapters.len(), 4);
        assert_eq!(report.adapters[0].info.name, "RTX 4090 Vulkan");
        assert_eq!(report.adapters[0].status, AdapterSelectionStatus::Selected);
        assert_eq!(report.adapters[1].info.name, "RTX 4090 GL");
        assert_eq!(
            report.adapters[1].status,
            AdapterSelectionStatus::NotSelectedLowerPriority
        );
        assert_eq!(report.adapters[2].info.name, "Intel UHD");
        assert_eq!(report.adapters[3].info.name, "llvmpipe");

        let rendered = report.to_string();
        assert!(rendered.contains("Evaluated 4 graphics adapters"));
        assert!(rendered.contains("[picked]"));
        assert!(rendered.contains("[viable, lower priority]"));
        assert!(!rendered.ends_with('\n'));
    }

    #[test]
    fn select_adapter_skips_incompatible_and_underpowered_adapters_with_reasons() {
        let candidates = vec![
            AdapterCandidate {
                info: test_adapter_info(
                    "NVIDIA RTX 3090",
                    wgpu::DeviceType::DiscreteGpu,
                    wgpu::Backend::Vulkan,
                ),
                surface_compatible: false,
                capabilities_result: Ok(()),
            },
            AdapterCandidate {
                info: test_adapter_info(
                    "Old Mesa",
                    wgpu::DeviceType::IntegratedGpu,
                    wgpu::Backend::Gl,
                ),
                surface_compatible: true,
                capabilities_result: Err(InsufficientDeviceCapabilities::CantDrawToTexture {
                    format: wgpu::TextureFormat::R32Float,
                }),
            },
            AdapterCandidate {
                info: test_adapter_info("llvmpipe", wgpu::DeviceType::Cpu, wgpu::Backend::Vulkan),
                surface_compatible: true,
                capabilities_result: Ok(()),
            },
        ];

        let (selected, report) = evaluate_adapter_candidates(
            candidates,
            wgpu::Backends::VULKAN | wgpu::Backends::GL,
            None,
        );

        assert_eq!(selected, Some(2));
        assert_eq!(report.adapters[0].info.name, "llvmpipe");
        assert_eq!(report.adapters[0].status, AdapterSelectionStatus::Selected);
        assert_eq!(
            report.adapters[1].status,
            AdapterSelectionStatus::Rejected(AdapterRejectionReason::IncompatibleWithSurface)
        );
        assert_eq!(
            report.adapters[2].status,
            AdapterSelectionStatus::Rejected(AdapterRejectionReason::InsufficientCapabilities(
                InsufficientDeviceCapabilities::CantDrawToTexture {
                    format: wgpu::TextureFormat::R32Float,
                }
            ))
        );

        let rendered = report.to_string();
        assert!(rendered.contains("[skipped: not compatible with the window's render surface]"));
        assert!(
            rendered
                .contains("[skipped: Adapter does not support drawing to texture format R32Float]")
        );
    }

    #[test]
    fn select_adapter_honors_case_insensitive_name_filter() {
        let make_candidates = || {
            vec![
                AdapterCandidate {
                    info: test_adapter_info(
                        "NVIDIA RTX A4500",
                        wgpu::DeviceType::DiscreteGpu,
                        wgpu::Backend::Vulkan,
                    ),
                    surface_compatible: true,
                    capabilities_result: Ok(()),
                },
                AdapterCandidate {
                    info: test_adapter_info(
                        "NVIDIA RTX A4500",
                        wgpu::DeviceType::DiscreteGpu,
                        wgpu::Backend::Vulkan,
                    ),
                    surface_compatible: true,
                    capabilities_result: Ok(()),
                },
                AdapterCandidate {
                    info: test_adapter_info(
                        "NVIDIA GeForce RTX 3090",
                        wgpu::DeviceType::DiscreteGpu,
                        wgpu::Backend::Vulkan,
                    ),
                    surface_compatible: true,
                    capabilities_result: Ok(()),
                },
            ]
        };

        let (selected, report) = evaluate_adapter_candidates(
            make_candidates(),
            wgpu::Backends::VULKAN,
            Some("  rtx 3090 "),
        );
        assert_eq!(selected, Some(2));
        assert_eq!(report.adapter_name_filter.as_deref(), Some("rtx 3090"));
        assert_eq!(report.adapters[0].info.name, "NVIDIA GeForce RTX 3090");
        assert_eq!(report.adapters[0].status, AdapterSelectionStatus::Selected);
        assert_eq!(
            report.adapters[1].status,
            AdapterSelectionStatus::Rejected(AdapterRejectionReason::NameFilterMismatch {
                filter: "rtx 3090".to_owned(),
            })
        );
        assert!(report.to_string().contains("name filter: \"rtx 3090\""));

        // Whitespace-only filter behaves as unset and falls back to default ranking.
        let (selected_blank, report_blank) =
            evaluate_adapter_candidates(make_candidates(), wgpu::Backends::VULKAN, Some("   "));
        assert_eq!(selected_blank, Some(0));
        assert_eq!(report_blank.adapter_name_filter, None);
    }

    #[test]
    fn select_adapter_error_lists_all_rejected_adapters() {
        let candidates = vec![
            AdapterCandidate {
                info: test_adapter_info(
                    "NVIDIA RTX 3090",
                    wgpu::DeviceType::DiscreteGpu,
                    wgpu::Backend::Vulkan,
                ),
                surface_compatible: false,
                capabilities_result: Ok(()),
            },
            AdapterCandidate {
                info: test_adapter_info(
                    "Old Intel",
                    wgpu::DeviceType::IntegratedGpu,
                    wgpu::Backend::Gl,
                ),
                surface_compatible: true,
                capabilities_result: Err(InsufficientDeviceCapabilities::TooLowShaderModel {
                    required: wgpu::ShaderModel::Sm4,
                    actual: wgpu::ShaderModel::Sm2,
                }),
            },
        ];

        let (selected, report) = evaluate_adapter_candidates(
            candidates,
            wgpu::Backends::VULKAN | wgpu::Backends::GL,
            None,
        );
        assert_eq!(selected, None);

        let err = SelectAdapterError::NoSuitableAdapter {
            report: Box::new(report),
        };
        let message = err.to_string();
        assert!(message.starts_with("No suitable graphics adapter was found.\n"));
        assert!(message.contains("NVIDIA RTX 3090"));
        assert!(message.contains("not compatible with the window's render surface"));
        assert!(message.contains("Old Intel"));
        assert!(message.contains("minimum shader model required"));
    }

    #[test]
    fn select_adapter_empty_list_returns_no_adapter_error() {
        let err = select_adapter_with_report(&[], wgpu::Backends::VULKAN, None, None)
            .expect_err("empty adapter slice should return NoAdapter");
        assert!(matches!(
            err,
            SelectAdapterError::NoAdapter {
                enabled_backends
            } if enabled_backends == wgpu::Backends::VULKAN
        ));
    }
}
