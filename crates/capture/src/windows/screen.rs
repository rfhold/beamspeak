use std::slice;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beamspeak_core::ShareKind;
use beamspeak_native::{Capture, Film, Order, RATE};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCapturePicker, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Shell::IInitializeWithWindow;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetForegroundWindow};
use windows::core::{Interface, Result};

use super::Showing;

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const BUFFERS: i32 = 2;

pub async fn screen() -> std::result::Result<Option<Capture>, String> {
    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        return Err("This needs a newer version of Windows.".into());
    }
    let choice = async { pick()?.PickSingleItemAsync()?.await };
    match choice.await {
        Ok(item) => start(&item).map(Some).map_err(|error| error.message()),
        // There is no item, and nothing went wrong.
        Err(error) if error.code().is_ok() => Ok(None),
        Err(error) => Err(error.message()),
    }
}

/// The system's dialog, which has to belong to a window.
fn pick() -> Result<GraphicsCapturePicker> {
    let picker = GraphicsCapturePicker::new()?;
    // SAFETY: These are plain calls, and the window is one of the system's.
    unsafe {
        let mut window = GetActiveWindow();
        if window.is_invalid() {
            window = GetForegroundWindow();
        }
        picker.cast::<IInitializeWithWindow>()?.Initialize(window)?;
    }
    Ok(picker)
}

/// The system does not tell, but only windows have their title as a name.
fn kind_of(item: &GraphicsCaptureItem) -> ShareKind {
    let title = item.DisplayName().unwrap_or_default();
    // SAFETY: The title is valid during the call.
    let has_window = !title.is_empty() && unsafe { FindWindowW(None, &title) }.is_ok();
    match has_window {
        true => ShareKind::Window,
        false => ShareKind::Screen,
    }
}

struct Running {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    /// The source ends with it.
    _item: GraphicsCaptureItem,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

fn start(item: &GraphicsCaptureItem) -> Result<Capture> {
    let reader = Reader::new()?;
    let device = reader.device_for_system()?;
    let size = item.Size()?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, FORMAT, BUFFERS, size)?;
    let (film, mut capture) = Capture::new(kind_of(item), false);
    let showing = Arc::new(Showing::new(Some(film)));

    let ended = showing.clone();
    item.Closed(&TypedEventHandler::new(move |_, _| {
        ended.lock().unwrap().take();
        Ok(())
    }))?;
    let state = Mutex::new((reader, size));
    pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, _>::new(
        move |pool, _| {
            let Some(pool) = &*pool else {
                return Ok(());
            };
            let frame = pool.TryGetNextFrame()?;
            let now = frame.ContentSize()?;
            let (reader, size) = &mut *state.lock().unwrap();
            if let Some(film) = &*showing.lock().unwrap() {
                let surface: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
                // SAFETY: The surfaces of this pool are such textures.
                let texture = unsafe { surface.GetInterface()? };
                reader.show(film, &texture, now)?;
            }
            frame.Close()?;
            // Windows change their size.
            if now != *size && now.Width > 0 && now.Height > 0 {
                *size = now;
                pool.Recreate(&reader.device_for_system()?, FORMAT, BUFFERS, now)?;
            }
            Ok(())
        },
    ))?;

    let session = pool.CreateCaptureSession(item)?;
    // Only newer versions of Windows know this, and more does no harm.
    let _ = session.SetMinUpdateInterval(Duration::from_secs(1).div_f32(RATE as f32).into());
    session.StartCapture()?;
    capture.keep(Running {
        session,
        pool,
        _item: item.clone(),
    });
    Ok(capture)
}

/// Brings pictures from the graphics card.
struct Reader {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// Which the processor may read, and its size.
    copy: Option<(ID3D11Texture2D, u32, u32)>,
}

impl Reader {
    fn new() -> Result<Self> {
        Self::on(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| Self::on(D3D_DRIVER_TYPE_WARP))
    }

    fn on(driver: D3D_DRIVER_TYPE) -> Result<Self> {
        let (mut device, mut context) = (None, None);
        // SAFETY: Both targets outlive the call.
        unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let none = || windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
        Ok(Self {
            device: device.ok_or_else(none)?,
            context: context.ok_or_else(none)?,
            copy: None,
        })
    }

    fn device_for_system(&self) -> Result<IDirect3DDevice> {
        let device: IDXGIDevice = self.device.cast()?;
        // SAFETY: The device is valid.
        unsafe { CreateDirect3D11DeviceFromDXGIDevice(&device)?.cast() }
    }

    /// Shows the part of this that has content.
    fn show(&mut self, film: &Film, texture: &ID3D11Texture2D, content: SizeInt32) -> Result<()> {
        let mut about = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: The copy has the size and format of the texture, and is only
        // read while it is mapped, within the rows that it has.
        unsafe {
            texture.GetDesc(&mut about);
            let (width, height) = (about.Width, about.Height);
            let copy = match &self.copy {
                Some((copy, wide, high)) if (*wide, *high) == (width, height) => copy.clone(),
                _ => {
                    about.Usage = D3D11_USAGE_STAGING;
                    about.BindFlags = 0;
                    about.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                    about.MiscFlags = 0;
                    let mut copy = None;
                    self.device.CreateTexture2D(&about, None, Some(&mut copy))?;
                    let Some(copy) = copy else {
                        return Ok(());
                    };
                    self.copy = Some((copy.clone(), width, height));
                    copy
                }
            };
            self.context.CopyResource(&copy, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let stride = mapped.RowPitch as usize;
            let pixels = slice::from_raw_parts(mapped.pData.cast(), stride * height as usize);
            let side = |content: i32, all: u32| content.clamp(0, all as i32) as usize;
            let size = (side(content.Width, width), side(content.Height, height));
            if size.0 >= 2 && size.1 >= 2 {
                film.show(pixels, stride, size, Order::Bgra);
            }
            self.context.Unmap(&copy, 0);
        }
        Ok(())
    }
}
