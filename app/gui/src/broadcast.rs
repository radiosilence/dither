use crate::library::library;
use dither_client::api::{Studio, StudioAction};
use koan_kit::app::*;
use koan_kit::components::{Button, ButtonKind, CopyText, Form, FormRow, FormSection};
use koan_kit::theme::Look;

#[derive(Default)]
pub struct Page {
    studio: Option<Studio>,
    pending: bool,
}

impl Page {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut page = Self::default();
        page.reload(cx);
        page
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.request(StudioAction::Read, cx);
    }

    fn request(&mut self, action: StudioAction, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.pending = true;
        let this = cx.entity().downgrade();
        let finish = move |studio, cx: &mut App| {
            this.update(cx, |page, cx| {
                page.studio = studio;
                page.pending = false;
                cx.notify();
            })
            .ok();
        };
        let failed = finish.clone();
        library(cx).update(cx, |lib, cx| {
            lib.call_or(
                cx,
                move |s| s.client.studio(&s.me, action),
                move |_, studio, cx| finish(Some(studio), cx),
                move |cx| failed(None, cx),
            )
        });
        cx.notify();
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let mut section = FormSection::titled("live broadcast");
        if let Some(studio) = &self.studio {
            if let Some(stream) = &studio.stream {
                let id = stream.id.clone();
                for (name, value) in [
                    ("server", &studio.server),
                    ("stream key", &stream.key),
                    ("viewer link", &stream.watch),
                ] {
                    section = section.row(
                        FormRow::new(name)
                            .stacked()
                            .control(CopyText::new(name, value.clone())),
                    );
                }
                let watch = stream.watch.clone();
                if watch.starts_with("https://") || watch.starts_with("http://") {
                    section = section.row(
                        FormRow::new("").control(
                            Button::new("player", ButtonKind::Bordered)
                                .label("open player")
                                .on_click(move |_, _, cx| cx.open_url(&watch)),
                        ),
                    );
                }
                section=section.row(FormRow::new("").control(Button::new("end",ButtonKind::Bordered).label("end broadcast").disabled(self.pending).on_click(cx.listener(move|page,_,_,cx|page.request(StudioAction::End(id.clone()),cx)))))
                .footer("In OBS choose Custom, H.264 and AAC. Share only the viewer link. Stop streaming in OBS before ending the broadcast.");
            } else if studio.busy {
                section = section.footer("Another broadcast is using this server.");
            } else {
                section=section.row(FormRow::new("").control(Button::new("create",ButtonKind::Bordered).label("create broadcast").disabled(self.pending).on_click(cx.listener(|page,_,_,cx|page.request(StudioAction::Create,cx)))))
                .footer("Create an unlisted stream for up to two hours. The server keeps no recording.");
            }
        }
        section = section.row(
            FormRow::new("").control(
                Button::new("refresh", ButtonKind::Bordered)
                    .label(if self.pending {
                        "loading…"
                    } else {
                        "refresh"
                    })
                    .disabled(self.pending)
                    .on_click(cx.listener(|page, _, _, cx| page.reload(cx))),
            ),
        );
        Form::new("broadcast")
            .section(section)
            .build(&look)
            .under_bar()
    }
}
