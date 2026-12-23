//! Test helpers (`test-util` feature): a tiny Annex-B H.264 access unit for
//! decode / present tests that must not depend on a running host.

use std::ptr;

use ffmpeg_next::ffi;

/// One 16×16 IDR access unit (SPS/PPS + slice) encoded with `libx264`;
/// `None` when the system FFmpeg lacks `libx264`.
pub fn encode_tiny_h264() -> Option<Vec<u8>> {
    unsafe {
        let name = std::ffi::CString::new("libx264").ok()?;
        let codec = ffi::avcodec_find_encoder_by_name(name.as_ptr());
        if codec.is_null() {
            return None;
        }
        let ctx = ffi::avcodec_alloc_context3(codec);
        if ctx.is_null() {
            return None;
        }
        (*ctx).width = 16;
        (*ctx).height = 16;
        (*ctx).time_base = ffi::AVRational { num: 1, den: 30 };
        (*ctx).framerate = ffi::AVRational { num: 30, den: 1 };
        (*ctx).pix_fmt = ffi::AVPixelFormat::AV_PIX_FMT_YUV420P;
        (*ctx).gop_size = 1;
        (*ctx).max_b_frames = 0;
        (*ctx).flags |= ffi::AV_CODEC_FLAG_GLOBAL_HEADER as i32;

        let mut opts: *mut ffi::AVDictionary = ptr::null_mut();
        let k = std::ffi::CString::new("preset").ok()?;
        let v = std::ffi::CString::new("ultrafast").ok()?;
        ffi::av_dict_set(&mut opts, k.as_ptr(), v.as_ptr(), 0);
        let k2 = std::ffi::CString::new("tune").ok()?;
        let v2 = std::ffi::CString::new("zerolatency").ok()?;
        ffi::av_dict_set(&mut opts, k2.as_ptr(), v2.as_ptr(), 0);

        if ffi::avcodec_open2(ctx, codec, &mut opts) < 0 {
            ffi::av_dict_free(&mut opts);
            ffi::avcodec_free_context(&mut (ctx as *mut _));
            return None;
        }
        ffi::av_dict_free(&mut opts);

        let frame = ffi::av_frame_alloc();
        let packet = ffi::av_packet_alloc();
        if frame.is_null() || packet.is_null() {
            if !frame.is_null() {
                ffi::av_frame_free(&mut (frame as *mut _));
            }
            if !packet.is_null() {
                ffi::av_packet_free(&mut (packet as *mut _));
            }
            ffi::avcodec_free_context(&mut (ctx as *mut _));
            return None;
        }
        (*frame).format = (*ctx).pix_fmt as i32;
        (*frame).width = 16;
        (*frame).height = 16;
        if ffi::av_frame_get_buffer(frame, 32) < 0 {
            ffi::av_frame_free(&mut (frame as *mut _));
            ffi::av_packet_free(&mut (packet as *mut _));
            ffi::avcodec_free_context(&mut (ctx as *mut _));
            return None;
        }
        if ffi::av_frame_make_writable(frame) < 0 {
            ffi::av_frame_free(&mut (frame as *mut _));
            ffi::av_packet_free(&mut (packet as *mut _));
            ffi::avcodec_free_context(&mut (ctx as *mut _));
            return None;
        }

        // Y=plane0 solid mid, U/V=128 → roughly green-grey.
        let y_size = ((*frame).linesize[0] * 16) as usize;
        ptr::write_bytes((*frame).data[0], 180, y_size);
        let uv_h = 8;
        let u_size = ((*frame).linesize[1] * uv_h) as usize;
        let v_size = ((*frame).linesize[2] * uv_h) as usize;
        ptr::write_bytes((*frame).data[1], 64, u_size);
        ptr::write_bytes((*frame).data[2], 64, v_size);
        (*frame).pts = 0;

        if ffi::avcodec_send_frame(ctx, frame) < 0 {
            ffi::av_frame_free(&mut (frame as *mut _));
            ffi::av_packet_free(&mut (packet as *mut _));
            ffi::avcodec_free_context(&mut (ctx as *mut _));
            return None;
        }
        // Flush encoder.
        let _ = ffi::avcodec_send_frame(ctx, ptr::null());

        let mut out = Vec::new();
        // Prepend extradata (SPS/PPS) when GLOBAL_HEADER is set.
        if (*ctx).extradata_size > 0 && !(*ctx).extradata.is_null() {
            let n = (*ctx).extradata_size as usize;
            let slice = std::slice::from_raw_parts((*ctx).extradata, n);
            out.extend_from_slice(slice);
        }
        loop {
            let ret = ffi::avcodec_receive_packet(ctx, packet);
            if ret == ffi::AVERROR(ffi::EAGAIN) || ret == ffi::AVERROR_EOF {
                break;
            }
            if ret < 0 {
                break;
            }
            let size = (*packet).size as usize;
            let data = std::slice::from_raw_parts((*packet).data, size);
            out.extend_from_slice(data);
            ffi::av_packet_unref(packet);
        }

        ffi::av_frame_free(&mut (frame as *mut _));
        ffi::av_packet_free(&mut (packet as *mut _));
        ffi::avcodec_free_context(&mut (ctx as *mut _));
        if out.is_empty() { None } else { Some(out) }
    }
}
