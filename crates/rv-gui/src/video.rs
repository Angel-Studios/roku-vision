//! Native `wgpu` video texture and pixel upload for the viewer screen.

use std::time::{Duration, Instant};

use eframe::egui;
use eframe::egui_wgpu::{self, wgpu};
use rv_engine::frame::RgbaImage;

/// Native `wgpu` texture that holds the newest decoded video frame.
#[derive(Default)]
pub(crate) struct VideoTexture {
    texture: Option<wgpu::Texture>,
    id: Option<egui::TextureId>,
    size: [u32; 2],
}

impl VideoTexture {
    /// Make the texture when the size changes, write the pixels with
    /// `queue.write_texture`, and return the time of the write.
    pub(crate) fn upload(&mut self, state: &egui_wgpu::RenderState, image: &RgbaImage) -> Duration {
        if image.width == 0 || image.height == 0 {
            return Duration::ZERO;
        }
        let Some(expected_bytes) = expected_rgba_len(image.width, image.height) else {
            return Duration::ZERO;
        };
        if image.data.len() < expected_bytes {
            return Duration::ZERO;
        }

        let new_size = [image.width, image.height];
        let extent = wgpu::Extent3d {
            width: image.width,
            height: image.height,
            depth_or_array_layers: 1,
        };

        if self.texture.is_none() || self.size != new_size {
            let texture = state.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rv-gui-video"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let mut renderer = state.renderer.write();
            match self.id {
                Some(id) => renderer.update_egui_texture_from_wgpu_texture(
                    &state.device,
                    &view,
                    wgpu::FilterMode::Linear,
                    id,
                ),
                None => {
                    self.id = Some(renderer.register_native_texture(
                        &state.device,
                        &view,
                        wgpu::FilterMode::Linear,
                    ));
                }
            }
            drop(renderer);
            self.texture = Some(texture);
            self.size = new_size;
        }

        let Some(texture) = self.texture.as_ref() else {
            return Duration::ZERO;
        };
        let bytes_per_row = image.width.saturating_mul(4);
        let start = Instant::now();
        state.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &image.data[..expected_bytes],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(image.height),
            },
            extent,
        );
        start.elapsed()
    }

    /// Return the registered `egui` texture ID, when a frame uploaded.
    pub(crate) fn id(&self) -> Option<egui::TextureId> {
        self.id
    }

    /// Return the current texture size in pixels (`[width, height]`).
    pub(crate) fn size(&self) -> [u32; 2] {
        self.size
    }
}

fn expected_rgba_len(width: u32, height: u32) -> Option<usize> {
    let w = usize::try_from(width).ok()?;
    let h = usize::try_from(height).ok()?;
    w.checked_mul(h)?.checked_mul(4)
}

#[cfg(test)]
mod tests {
    use super::expected_rgba_len;

    #[test]
    fn expected_rgba_len_handles_overflow() {
        assert_eq!(expected_rgba_len(1920, 1080), Some(1920 * 1080 * 4));
        assert_eq!(expected_rgba_len(0, 10), Some(0));
    }
}
