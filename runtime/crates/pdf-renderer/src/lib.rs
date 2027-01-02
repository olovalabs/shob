use hayro::{
	RenderCache, RenderSettings,
	hayro_interpret::{InterpreterSettings, util::TransformExt},
	hayro_syntax::{LoadPdfError, Pdf},
	kurbo::Affine,
	render_into,
	vello_cpu::{
		Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit, color::palette::css::WHITE,
	},
};

const MAX_LONG_SIDE_PX: u32 = 8192;

pub struct PageImage {
	pub png: Vec<u8>,
	pub width: u32,
	pub height: u32,
	pub page_count: u32,
}

#[derive(Debug)]
pub enum RenderError {
	Load(&'static str),
	PageRange { page: u32, page_count: u32 },
	Render(String),
}

impl std::fmt::Display for RenderError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Load(message) => f.write_str(message),
			Self::Render(message) => f.write_str(message),
			Self::PageRange { page, page_count } => write!(
				f,
				"PDF page {page} is out of range: the document has {page_count} page{}",
				if *page_count == 1 { "" } else { "s" }
			),
		}
	}
}

impl std::error::Error for RenderError {}

/// Rasterize a one-indexed page to PNG, preserving its aspect ratio and rotation.
///
/// # Errors
///
/// Returns an error if the PDF cannot be loaded, the page is missing, or it cannot be rendered.
pub fn render_page(data: Vec<u8>, page: u32, long_side_px: u32) -> Result<PageImage, RenderError> {
	if !(1..=MAX_LONG_SIDE_PX).contains(&long_side_px) {
		return Err(RenderError::Render(format!(
			"PDF page long side must be between 1 and {MAX_LONG_SIDE_PX} pixels"
		)));
	}
	let pdf = Pdf::new(data).map_err(|error| {
		RenderError::Load(match error {
			LoadPdfError::Decryption(_) => "Cannot decrypt the PDF",
			LoadPdfError::Invalid => "Cannot parse the PDF",
		})
	})?;
	let pages = pdf.pages();
	let page_count = u32::try_from(pages.len()).unwrap_or(u32::MAX);
	let target = page
		.checked_sub(1)
		.and_then(|index| pages.get(index as usize))
		.ok_or(RenderError::PageRange { page, page_count })?;
	let (page_width, page_height) = target.render_dimensions();
	let long_side = page_width.max(page_height);
	if !(page_width > 0.0 && page_height > 0.0 && long_side.is_finite()) {
		return Err(RenderError::Render(format!("PDF page {page} has no drawable area")));
	}
	let scale = long_side_px as f32 / long_side;
	let width = ((page_width * scale).round() as u16).max(1);
	let height = ((page_height * scale).round() as u16).max(1);
	let mut ctx = RenderContext::new(width, height);
	let transform = Affine::scale_non_uniform(
		f64::from(width) / f64::from(page_width),
		f64::from(height) / f64::from(page_height),
	) * target.initial_transform(true).to_kurbo();
	render_into(
		target,
		&RenderCache::new(),
		&InterpreterSettings::default(),
		&RenderSettings::default(),
		&mut ctx,
		transform,
	);
	ctx.flush();
	let mut pixmap = Pixmap::new(width, height);
	ctx.render_with(
		&mut pixmap,
		&mut Resources::default(),
		RasterizerSettings { target_init: TargetInit::Clear(WHITE), ..Default::default() },
	);
	let png = pixmap.into_png().map_err(|error| {
		RenderError::Render(format!("Cannot encode PDF page {page} as PNG: {error}"))
	})?;
	Ok(PageImage { png, width: u32::from(width), height: u32::from(height), page_count })
}
