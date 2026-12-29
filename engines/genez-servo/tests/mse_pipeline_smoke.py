#!/usr/bin/env python3
"""Observe real decoded PCM and video from separate native MSE SourceBuffers.

This isolated GStreamer/GI probe exercises the same patched source, decodebin3,
shared clock and bounded appsinks as the Rust backend. PCM is observed only in
this test process; no sample data is added to the browser or page protocol.
It establishes decoding and synchronized clock progression, not audibility.
"""
import argparse
import ctypes
import hashlib
import json
import math
import os
from pathlib import Path
import struct
import sys
import threading
import time

sys.dont_write_bytecode=True
from mse_smoke import fixtures


def loaded_library_identity(symbol):
    """Identify the mapped image containing the verified marker function."""
    address=ctypes.cast(symbol,ctypes.c_void_p).value
    for entry in Path('/proc/self/maps').read_text().splitlines():
        fields=entry.split(None,5)
        if len(fields)!=6:continue
        lower,upper=(int(value,16) for value in fields[0].split('-'))
        if not lower<=address<upper:continue
        path=Path(fields[5])
        assert path.name.startswith('libgstmse-genez-1.0.so.'),path
        before=path.stat()
        assert before.st_ino==int(fields[4]),'Mapped MSE library was replaced during the probe'
        digest=hashlib.sha256(path.read_bytes()).hexdigest()
        after=path.stat()
        assert (before.st_ino,before.st_size,before.st_mtime_ns)==(after.st_ino,after.st_size,after.st_mtime_ns), \
            'Mapped MSE library changed while hashing'
        return dict(path=str(path.resolve()),bytes=before.st_size,sha256=digest,
                    identification='Address of verified marker inside /proc/self/maps; matching file inode')
    raise AssertionError('Could not identify the loaded native MSE image')


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output',type=Path,required=True)
    arguments=parser.parse_args()
    import gi
    gi.require_version('Gst','1.0')
    from gi.repository import Gst,GObject,GLib
    Gst.init(None)
    native=ctypes.CDLL('libgstmse-genez-1.0.so.0')
    gst=ctypes.CDLL('libgstreamer-1.0.so.0')
    pointer=ctypes.c_void_p
    integer=ctypes.c_int

    def bind(library,name,result,parameters):
        function=getattr(library,name)
        function.restype=result;function.argtypes=parameters
        return function

    marker=bind(native,'genez_gst_mse_patch_version',ctypes.c_uint,[])
    assert marker()==1,'Unverified native MSE fork'
    new=bind(native,'gst_media_source_new',pointer,[])
    attach=bind(native,'gst_media_source_attach',None,[pointer,pointer])
    detach=bind(native,'gst_media_source_detach',None,[pointer])
    add=bind(native,'gst_media_source_add_source_buffer',pointer,[pointer,ctypes.c_char_p,pointer])
    append=bind(native,'gst_source_buffer_append_buffer',integer,[pointer,pointer,pointer])
    updating=bind(native,'gst_source_buffer_get_updating',integer,[pointer])
    eos=bind(native,'gst_media_source_end_of_stream',integer,[pointer,integer,pointer])
    ready=bind(native,'gst_mse_src_get_ready_state',integer,[pointer])
    tracks=[bind(native,'gst_mse_src_get_n_'+kind,ctypes.c_uint,[pointer]) for kind in('audio','video')]
    reference=bind(gst,'gst_mini_object_ref',pointer,[pointer])
    unref=bind(gst,'gst_object_unref',None,[pointer])
    bind(native,'gst_mse_src_get_type',ctypes.c_size_t,[])()
    source=new()
    assert source,'Native MediaSource allocation failed'
    mse=GObject.new(GObject.type_from_name('GstMseSrc'),name='mse-source')
    pipeline=Gst.parse_launch(
        'decodebin3 name=decoder '
        'decoder. ! queue max-size-bytes=2097152 max-size-time=1000000000 ! '
        'audioconvert ! audioresample ! audio/x-raw,format=F32LE,layout=interleaved ! '
        'volume name=volume ! tee name=decoded_audio '
        'decoded_audio. ! queue max-size-bytes=2097152 max-size-time=1000000000 ! fakesink sync=true async=false '
        'decoded_audio. ! queue max-size-bytes=2097152 max-size-time=1000000000 ! '
        'appsink name=audio max-buffers=2 drop=true sync=true async=false '
        'decoder. ! queue max-size-bytes=16777216 max-size-time=1000000000 ! '
        'videoconvert ! video/x-raw,format=BGRA ! appsink name=video max-buffers=2 drop=true sync=true async=false')
    decoder=pipeline.get_by_name('decoder')
    pipeline.add(mse)
    links=[]

    def link(_,pad):
        sink=decoder.get_static_pad('sink') if not links else decoder.request_pad_simple('sink_%u')
        result=pad.link(sink)
        links.append(dict(source=pad.name,target=sink.name,result=str(result),ok=result==Gst.PadLinkReturn.OK))

    mse.connect('pad-added',link)
    report=dict(result='FAIL',scope=__doc__,gstreamer=Gst.version_string(),library_abi=marker(),
                library=loaded_library_identity(marker),
                network_allowed=False,physical_audibility_verified=False,audio_sink='fakesink')
    bus=pipeline.get_bus()
    buffers=[]
    bus_eos=False

    def pump():
        nonlocal bus_eos
        for _ in range(64):
            if not GLib.MainContext.default().iteration(False):break
        for _ in range(64):
            message=bus.timed_pop_filtered(0,Gst.MessageType.ERROR|Gst.MessageType.EOS)
            if not message:break
            if message.type==Gst.MessageType.ERROR:
                error,_=message.parse_error()
                raise AssertionError(str(error))
            bus_eos=True

    def until(predicate,timeout=12):
        deadline=time.monotonic()+timeout
        while time.monotonic()<deadline:
            pump()
            if predicate():return
            time.sleep(.005)
        raise AssertionError(dict(error='Native MSE pipeline deadline exceeded',links=links,
                                  tracks=[get(hash(mse)) for get in tracks],ready=ready(hash(mse)),
                                  updating=[updating(buffer) for buffer in buffers]))

    try:
        attach(source,hash(mse))
        assert pipeline.set_state(Gst.State.PAUSED)!=Gst.StateChangeReturn.FAILURE
        data=fixtures()
        for kind in('video','audio'):
            mime=b'video/webm;codecs="vp8"' if kind=='video' else b'audio/webm;codecs="opus"'
            buffer=add(source,mime,None)
            assert buffer,kind
            buffers.append(buffer)
            encoded=Gst.Buffer.new_wrapped(data[kind])
            # appendBuffer consumes a full GstBuffer reference. Keep the GI
            # wrapper's own reference separate from the one handed to native.
            assert append(buffer,reference(hash(encoded)),None),kind
        until(lambda:not any(updating(buffer) for buffer in buffers))
        assert eos(source,0,None)
        until(lambda:all(get(hash(mse))==1 for get in tracks))
        assert len(links)==2 and all(row['ok'] for row in links),links
        audio=pipeline.get_by_name('audio');video=pipeline.get_by_name('video')
        assert pipeline.set_state(Gst.State.PLAYING)!=Gst.StateChangeReturn.FAILURE
        pcm_samples=0;pcm_peak=0.;pcm_energy=0.;channels=set();sample_rates=set();video_hashes=set();positions=[]
        deadline=time.monotonic()+2.5
        while time.monotonic()<deadline:
            pump()
            audio_sample=audio.emit('try-pull-sample',0)
            if audio_sample:
                caps=audio_sample.get_caps().get_structure(0)
                channels.add(caps.get_value('channels'));sample_rates.add(caps.get_value('rate'))
                buffer=audio_sample.get_buffer();raw=buffer.extract_dup(0,buffer.get_size())
                assert len(raw)%4==0 and len(raw)<=8*1024*1024
                for (value,) in struct.iter_unpack('<f',raw):
                    assert math.isfinite(value),'Decoded PCM contains non-finite samples'
                    pcm_samples+=1;pcm_peak=max(pcm_peak,abs(value));pcm_energy+=value*value
            video_sample=video.emit('try-pull-sample',0)
            if video_sample:
                buffer=video_sample.get_buffer();raw=buffer.extract_dup(0,buffer.get_size())
                assert len(raw)==160*96*4
                video_hashes.add(hashlib.sha256(raw).hexdigest())
            valid,position=pipeline.query_position(Gst.Format.TIME)
            if valid:positions.append(position/Gst.SECOND)
            time.sleep(.01)
        assert pcm_samples>1000 and pcm_peak>.005,(pcm_samples,pcm_peak)
        assert channels=={1} and sample_rates=={48000},(channels,sample_rates)
        assert len(video_hashes)>=5,len(video_hashes)
        assert positions and max(positions)-min(positions)>1.5,positions
        assert pipeline.set_state(Gst.State.PAUSED)!=Gst.StateChangeReturn.FAILURE
        until(lambda:pipeline.get_state(0)[1:]==(Gst.State.PAUSED,Gst.State.VOID_PENDING))
        assert pipeline.get_by_name('volume').seek_simple(
            Gst.Format.TIME,Gst.SeekFlags.FLUSH|Gst.SeekFlags.ACCURATE,3*Gst.SECOND)
        until(lambda:pipeline.get_state(0)[1:]==(Gst.State.PAUSED,Gst.State.VOID_PENDING))
        bus_eos=False
        assert pipeline.set_state(Gst.State.PLAYING)!=Gst.StateChangeReturn.FAILURE
        replay=dict(target_seconds=3,observations=[],distinct_video_frames=0,eos=False)
        report['seek_replay']=replay
        replay_frames=set()
        deadline=time.monotonic()+8
        last_observed=-1.
        while time.monotonic()<deadline:
            pump()
            while audio.emit('try-pull-sample',0):pass
            sample=video.emit('try-pull-sample',0)
            if sample:
                buffer=sample.get_buffer();raw=buffer.extract_dup(0,buffer.get_size())
                assert len(raw)==160*96*4
                replay_frames.add(hashlib.sha256(raw).hexdigest())
            valid,position=pipeline.query_position(Gst.Format.TIME)
            if valid:
                seconds=position/Gst.SECOND
                state=ready(hash(mse))
                if seconds-last_observed>=.04:
                    replay['observations'].append(dict(time=seconds,ready=state))
                    last_observed=seconds
                # Readiness must describe presentation at the sinks, not
                # encoded samples already pushed ahead into decoder queues.
                if 3.05<seconds<4.8:
                    assert state>=3,dict(error='Buffered presentation incorrectly declared starved',
                                         time=seconds,ready=state)
            if bus_eos:
                replay['eos']=True
                break
            time.sleep(.005)
        replay['distinct_video_frames']=len(replay_frames)
        assert replay['eos'],'Adaptive playback did not reach real pipeline EOS after seeking'
        assert len(replay_frames)>=3,replay
        assert replay['observations'] and replay['observations'][-1]['time']>=4.95,replay
        report.update(result='PASS',links=links,tracks=dict(audio=tracks[0](hash(mse)),video=tracks[1](hash(mse))),
                      media_ready_state=ready(hash(mse)),pcm=dict(samples=pcm_samples,peak=pcm_peak,
                      rms=math.sqrt(pcm_energy/pcm_samples),channels=sorted(channels),sample_rates=sorted(sample_rates)),
                      distinct_video_frames=len(video_hashes),clock_start=min(positions),clock_end=max(positions),
                      fixtures={kind:dict(bytes=len(value),sha256=hashlib.sha256(value).hexdigest()) for kind,value in data.items()})
    except BaseException as error:
        report['error']=str(error)
        raise
    finally:
        arguments.output.parent.mkdir(parents=True,exist_ok=True)
        arguments.output.write_text(json.dumps(report,indent=2)+'\n')
        def cleanup():
            pipeline.set_state(Gst.State.NULL);detach(source)
            for buffer in buffers:unref(buffer)
            unref(source)
        teardown_started=time.monotonic()
        teardown=threading.Thread(target=cleanup,daemon=True);teardown.start();teardown.join(5)
        report['teardown_seconds']=round(time.monotonic()-teardown_started,6)
        report['clean_teardown']=not teardown.is_alive()
        if teardown.is_alive():
            report.update(result='FAIL',teardown='Native pipeline did not close within five seconds')
            arguments.output.write_text(json.dumps(report,indent=2)+'\n')
            os._exit(1)
        arguments.output.write_text(json.dumps(report,indent=2)+'\n')
    print('Native MSE independent VP8/Opus: nonzero PCM, changing video, shared clock and seek/replay to real EOS: PASS')


if __name__=='__main__':main()
