//! Watching and setting the clipboard. Plasma 6 only has the newer protocol, Sway 1.9 and Plasma
//! 5.27 only the older one. They differ in nothing but their names.
use crate::{filter::OURS, offer_types, wayland::State};
use anyhow::{Context, Result};
use std::{
    fs::File,
    io::Write,
    os::fd::{AsFd, BorrowedFd},
    sync::{Arc, Mutex},
};
use wayland_client::{
    event_created_child,
    globals::GlobalList,
    protocol::wl_seat::WlSeat,
    Connection, Dispatch, Proxy, QueueHandle,
};

type Types = Mutex<Vec<String>>;

pub struct Content {
    mime: String,
    data: Arc<Vec<u8>>,
}

/// What another app has on the clipboard.
pub trait Offered {
    fn types(&self) -> Vec<String>;
    fn receive(&self, mime: String, to: BorrowedFd);
    fn destroy(&self);
}

pub trait Clipboard {
    fn put(&self, qh: &QueueHandle<State>, mime: String, data: Vec<u8>);
}

/// Starts watching. The first events tell what is on the clipboard already.
pub fn watch(globals: &GlobalList, qh: &QueueHandle<State>, seat: &WlSeat) -> Result<Box<dyn Clipboard>> {
    newer::watch(globals, qh, seat)
        .or_else(|| older::watch(globals, qh, seat))
        .context("this desktop does not let apps watch the clipboard")
}

macro_rules! data_control {
    ($name:ident, $versions:expr, $protocol:path, $manager_mod:ident $manager:ident,
     $device_mod:ident $device:ident, $offer_mod:ident $offer:ident, $source_mod:ident $source:ident) => {
        mod $name {
            use super::*;
            use $protocol::{
                $device_mod::{self as device, $device as Device},
                $manager_mod::$manager as Manager,
                $offer_mod::{self as offer, $offer as Offer},
                $source_mod::{self as source, $source as Source},
            };

            struct Both {
                manager: Manager,
                device: Device,
            }

            pub fn watch(globals: &GlobalList, qh: &QueueHandle<State>, seat: &WlSeat) -> Option<Box<dyn Clipboard>> {
                let manager: Manager = globals.bind(qh, $versions, ()).ok()?;
                let device = manager.get_data_device(seat, qh, ());
                Some(Box::new(Both { manager, device }))
            }

            impl Clipboard for Both {
                fn put(&self, qh: &QueueHandle<State>, mime: String, data: Vec<u8>) {
                    let source = self.manager.create_data_source(qh, Content { mime: mime.clone(), data: Arc::new(data) });
                    offer_types(&mime).iter().for_each(|t| source.offer((*t).into()));
                    self.device.set_selection(Some(&source));
                }
            }

            impl Offered for Offer {
                fn types(&self) -> Vec<String> {
                    self.data::<Types>().map(|t| t.lock().unwrap().clone()).unwrap_or_default()
                }
                fn receive(&self, mime: String, to: BorrowedFd) {
                    Offer::receive(self, mime, to.as_fd());
                }
                fn destroy(&self) {
                    Offer::destroy(self);
                }
            }

            impl Dispatch<Manager, ()> for State {
                fn event(_: &mut Self, _: &Manager, _: <Manager as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
            }

            impl Dispatch<Device, ()> for State {
                fn event(s: &mut Self, _: &Device, event: device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
                    match event {
                        device::Event::Selection { id } => s.selection(id.map(|o| Box::new(o) as Box<dyn Offered>)),
                        // Text that is only selected with the mouse is not a copy.
                        device::Event::PrimarySelection { id: Some(offer) } => offer.destroy(),
                        device::Event::Finished => s.finished = true,
                        _ => {}
                    }
                }
                event_created_child!(State, Device, [device::EVT_DATA_OFFER_OPCODE => (Offer, Types::default())]);
            }

            impl Dispatch<Offer, Types> for State {
                fn event(_: &mut Self, _: &Offer, event: offer::Event, types: &Types, _: &Connection, _: &QueueHandle<Self>) {
                    if let offer::Event::Offer { mime_type } = event {
                        types.lock().unwrap().push(mime_type);
                    }
                }
            }

            impl Dispatch<Source, Content> for State {
                fn event(_: &mut Self, s: &Source, event: source::Event, content: &Content, _: &Connection, _: &QueueHandle<Self>) {
                    match event {
                        source::Event::Send { mime_type, fd } if mime_type != OURS => {
                            debug_assert!(offer_types(&content.mime).contains(&mime_type.as_str()));
                            let data = content.data.clone();
                            // A slow reader must not hold up the clipboard.
                            std::thread::spawn(move || File::from(fd).write_all(&data));
                        }
                        source::Event::Cancelled => s.destroy(),
                        _ => {}
                    }
                }
            }
        }
    };
}

data_control!(
    newer, 1..=1, wayland_protocols::ext::data_control::v1::client,
    ext_data_control_manager_v1 ExtDataControlManagerV1,
    ext_data_control_device_v1 ExtDataControlDeviceV1,
    ext_data_control_offer_v1 ExtDataControlOfferV1,
    ext_data_control_source_v1 ExtDataControlSourceV1
);
data_control!(
    older, 1..=2, wayland_protocols_wlr::data_control::v1::client,
    zwlr_data_control_manager_v1 ZwlrDataControlManagerV1,
    zwlr_data_control_device_v1 ZwlrDataControlDeviceV1,
    zwlr_data_control_offer_v1 ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1 ZwlrDataControlSourceV1
);
