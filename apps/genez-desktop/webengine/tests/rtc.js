// Two local peers with muted output. No STUN/TURN or signalling service.
// Test-only, short-lived shared CryptoKey. Exercise real WebCrypto on the Opus
// frames. The site owns key agreement and its own media formats in production.
(async () => {
    const report = window.probe = {status: "running", frames: {}, remote: {}};
    const abort = reason => { report.status = "error"; report.reason = String(reason); };
    let stream;
    let player;
    const workerUrl = URL.createObjectURL(new Blob([`
        self.onrtctransform = ({transformer}) => {
            let count = 0;
            const {key, audioKey} = transformer.options;
            // Decode authenticated Opus packets in memory. An unattached
            // WebRTC track may never start its system audio output clock.
            let decoder;
            if (key === "receive-audio") {
                decoder = new AudioDecoder({
                    output(samples) {
                        self.postMessage({samples:samples.numberOfFrames});
                        samples.close();
                    },
                    error(e) { self.postMessage({error:e.name}); }
                });
                decoder.configure({codec:"opus", sampleRate:48000, numberOfChannels:1});
            }
            transformer.readable.pipeThrough(new TransformStream({
                async transform(frame, writer) {
                    if (key === "send-audio") {
                        const iv = crypto.getRandomValues(new Uint8Array(12));
                        const cipher = await crypto.subtle.encrypt({name:"AES-GCM", iv}, audioKey, frame.data);
                        const packet = new Uint8Array(iv.length + cipher.byteLength);
                        packet.set(iv);
                        packet.set(new Uint8Array(cipher), iv.length);
                        frame.data = packet.buffer;
                    } else if (key === "receive-audio") {
                        const iv = new Uint8Array(frame.data, 0, 12);
                        frame.data = await crypto.subtle.decrypt({name:"AES-GCM", iv}, audioKey, frame.data.slice(12));
                        decoder.decode(new EncodedAudioChunk({
                            type:"key", timestamp:frame.timestamp * 1000000 / 48000, data:frame.data
                        }));
                    }
                    if (frame.data.byteLength && count++ < 5) self.postMessage({key, count});
                    writer.enqueue(frame);
                }
            })).pipeTo(transformer.writable).catch(error => self.postMessage({error:error.name}));
        };
    `], {type: "text/javascript"}));
    const worker = new Worker(workerUrl);
    worker.onmessage = ({data}) => {
        if (data.error) abort(data.error);
        else if (data.samples) report.audioSamples = (report.audioSamples || 0) + data.samples;
        else report.frames[data.key] = data.count;
    };
    const a = new RTCPeerConnection({iceServers: []});
    const b = new RTCPeerConnection({iceServers: []});
    const ping = a.createDataChannel("ping");
    let audioKey;
    const bind = (endpoint, key) => {
        endpoint.transform = new RTCRtpScriptTransform(worker, {key, audioKey});
    };
    const describe = async (pc, description) => {
        await pc.setLocalDescription(description);
        if (pc.iceGatheringState !== "complete") {
            await new Promise(resolve => pc.onicegatheringstatechange = () => {
                if (pc.iceGatheringState === "complete") resolve();
            });
        }
        return pc.localDescription;
    };
    try {
        report.secure = window.isSecureContext;
        report.isolatedApis = [typeof AudioWorkletNode, typeof MediaRecorder,
            typeof navigator.mediaDevices.getDisplayMedia, typeof Notification,
            typeof navigator.geolocation.getCurrentPosition, typeof RTCRtpScriptTransform,
            typeof indexedDB.open, typeof navigator.serviceWorker.register];
        const hash = await crypto.subtle.digest("SHA-256", new Uint8Array([0, 1, 2]));
        report.cryptoBytes = hash.byteLength;
        audioKey = await crypto.subtle.generateKey({name:"AES-GCM", length:256}, false, ["encrypt","decrypt"]);
        const wasm = await WebAssembly.instantiate(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
        report.wasm = wasm.instance instanceof WebAssembly.Instance;
        stream = await navigator.mediaDevices.getUserMedia({audio:true, video:true});
        report.captured = stream.getTracks().map(t => t.kind).sort();
        for (const track of stream.getTracks()) bind(a.addTrack(track, stream), "send-" + track.kind);
        b.ontrack = event => {
            bind(event.receiver, "receive-" + event.track.kind);
            if (event.track.kind === "audio") {
                // This callback runs without a fresh gesture, as when a
                // second participant arrives after the room was created.
                player = new Audio();
                player.srcObject = new MediaStream([event.track]);
                player.play().catch(error => abort("playback " + error.name));
            }
        };
        b.ondatachannel = ({channel}) => {
            channel.onmessage = event => channel.send(event.data);
        };
        let start;
        ping.onopen = () => { start = performance.now(); ping.send("round-trip"); };
        ping.onmessage = ({data}) => {
            if (data === "round-trip") report.rttMs = performance.now() - start;
        };
        await b.setRemoteDescription(await describe(a, await a.createOffer()));
        await a.setRemoteDescription(await describe(b, await b.createAnswer()));
        report.candidates = [a,b].map(pc => (pc.localDescription.sdp.match(/^a=candidate:/gm) || []).length);
        const until = performance.now() + 12000;
        while (performance.now() < until) {
            await new Promise(resolve => setTimeout(resolve, 50));
            if (report.status === "error") return;
            report.connection = [a.connectionState, b.connectionState];
            const stats = await b.getStats();
            for (const rec of stats.values()) {
                if (rec.type === "inbound-rtp") report.remote[rec.kind] = rec.packetsReceived;
                if (rec.type === "inbound-rtp" && rec.kind === "audio") {
                    report.codec = stats.get(rec.codecId)?.mimeType;
                }
            }
            report.played = player && !player.paused ? player.currentTime : 0;
            if (report.played > 0.1 && report.audioSamples > 0 && report.rttMs >= 0 && ["audio","video"].every(kind =>
                    report.remote[kind] > 0 && report.frames["send-" + kind] >= 3 &&
                    report.frames["receive-" + kind] >= 3)) {
                report.status = "ok";
                return;
            }
        }
        abort("timeout");
    } catch (error) {
        abort(error.name + " " + error.message);
    } finally {
        if (player) {
            player.pause();
            player.srcObject = null;
        }
        if (stream) stream.getTracks().forEach(track => track.stop());
        a.close();
        b.close();
        worker.terminate();
        URL.revokeObjectURL(workerUrl);
    }
})();
