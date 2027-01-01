use super::*;
use crate::limits::{MAX_ENDPOINT_RESPONSE_ENCODED_BYTES, MAX_QUERY_BYTES, MAX_RETURNED_MATCHES};
use shepr_protocol::command::EndpointError;

impl App {
    pub(crate) fn handle_pane_clear(&mut self, target: &PaneTarget) -> HandlerResult {
        let (_, pane_id) = self.endpoint_pane(&target.pane_id)?;
        let Some(runtime) = self.lookup_runtime(pane_id) else {
            return Err(pane_missing(&target.pane_id).into());
        };
        match runtime.clear_screen() {
            Ok(change) => Handled::done_with_effects(EndpointEffects::pane_viewers(
                pane_id,
                change.is_changed(),
            )),
            Err(shepr_mux::pane::PaneClearError::AlternateScreenActive) => {
                Err(EndpointError::AlternateScreen(target.pane_id).into())
            }
            Err(err) => Err(EndpointError::ResourceFailure(format!(
                "the pane could not be cleared: {err}"
            ))
            .into()),
        }
    }

    pub(crate) fn handle_pane_scroll(
        &mut self,
        params: &PaneScrollParams,
    ) -> HandlerResult<PaneInfoReply> {
        let (_, pane_id) = self.endpoint_pane(&params.pane_id)?;
        let Some(runtime) = self.lookup_runtime(pane_id) else {
            return Err(pane_missing(&params.pane_id).into());
        };
        let scroll_changed = runtime
            .set_scroll_offset_from_bottom(params.offset_from_bottom)
            .is_changed();
        let Some(pane) = self.pane_info(pane_id) else {
            return Err(HandlerError {
                error: pane_missing(&params.pane_id),
                effects: EndpointEffects::pane_viewers(pane_id, scroll_changed),
            });
        };
        Handled::reply_with_effects(
            PaneInfoReply {
                pane: Box::new(pane),
            },
            EndpointEffects::pane_viewers(pane_id, scroll_changed),
        )
    }

    pub(crate) fn pane_selection_text(
        &self,
        params: &PaneSelectionReadParams,
    ) -> Result<String, EndpointError> {
        let (_, pane_id) = self.endpoint_pane(&params.pane_id)?;
        let Some(runtime) = self.lookup_runtime(pane_id) else {
            return Err(pane_missing(&params.pane_id));
        };
        let selection =
            shepr_vt::selection::Selection::range(pane_id, params.anchor, params.cursor);
        // Raw text alone can rule out a reply. The encoder still checks
        // the complete response including its envelope.
        runtime.read().extract_selection(
            params.screen_generation,
            &selection,
            MAX_ENDPOINT_RESPONSE_ENCODED_BYTES,
        )
    }

    pub(crate) fn handle_pane_selection_read(
        &mut self,
        params: PaneSelectionReadParams,
    ) -> HandlerResult<PaneSelectionReply> {
        let text = self.pane_selection_text(&params)?;
        Handled::reply(PaneSelectionReply {
            pane_id: params.pane_id,
            screen_generation: params.screen_generation,
            text,
        })
    }

    pub(crate) fn handle_pane_copy_motion(
        &mut self,
        params: PaneCopyMotionParams,
    ) -> HandlerResult<PaneCopyMotionReply> {
        let (_, pane_id) = self.endpoint_pane(&params.pane_id)?;
        let Some(runtime) = self.lookup_runtime(pane_id) else {
            return Err(pane_missing(&params.pane_id).into());
        };
        let target = runtime
            .read()
            .copy_motion(params.screen_generation, params.cursor, params.motion)
            .map_err(EndpointError::CopyRead)?;
        Handled::reply(PaneCopyMotionReply {
            pane_id: params.pane_id,
            screen_generation: params.screen_generation,
            cursor: target,
        })
    }

    pub(crate) fn handle_pane_copy_search(
        &mut self,
        params: &PaneCopySearchParams,
    ) -> HandlerResult<PaneCopySearchReply> {
        let (_, pane_id) = self.endpoint_pane(&params.pane_id)?;
        let Some(runtime) = self.lookup_runtime(pane_id) else {
            return Err(pane_missing(&params.pane_id).into());
        };
        if params.query.len() > MAX_QUERY_BYTES {
            return Err(
                EndpointError::InvalidArgument("copy search query is too large".into()).into(),
            );
        }
        let previous = params
            .previous
            .map(|previous| shepr_mux::pane::TerminalTextRange {
                start: previous.start,
                end: previous.end,
            });
        let direction = params.direction;
        let (result, history_origin) = runtime
            .read()
            .search_text_window(
                params.screen_generation,
                shepr_mux::pane::TerminalTextSearch {
                    query: &params.query,
                    case: shepr_mux::pane::TerminalSearchCase::Smart,
                    direction,
                    cursor: params.cursor,
                    previous,
                    limit: shepr_mux::pane::TerminalSearchLimit::new(MAX_RETURNED_MATCHES),
                },
            )
            .map_err(EndpointError::CopyRead)?;
        let matches = result
            .matches
            .into_iter()
            .map(|text_match| PaneTextRange {
                start: text_match.start,
                end: text_match.end,
            })
            .collect();
        Handled::reply(PaneCopySearchReply {
            pane_id: params.pane_id,
            screen_generation: params.screen_generation,
            search: shepr_protocol::command::PaneCopySearch {
                history_origin,
                matches,
                total: result.total,
                current: result.current.map(|position| {
                    shepr_protocol::command::PaneCopySearchPosition {
                        window_index: position.window_index,
                        global_index: position.global_index,
                    }
                }),
            },
        })
    }
}
