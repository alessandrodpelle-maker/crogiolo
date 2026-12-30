/* SPDX-License-Identifier: AGPL-3.0-or-later */
/* Crogiolo: programmi scritti per RtAudio 5 con la libreria 6.
 *
 * Fino alla 5 i dispositivi si contavano da 0 a getDeviceCount()-1. La 6 dà a ognuno un numero suo
 * (da 129 in su) e non solleva più eccezioni: un programma vecchio compila lo stesso, ma non trova
 * nessun dispositivo. Questa classe conta di nuovo da 0 e solleva di nuovo gli errori. */
#if defined(__cplusplus) && defined(__has_include)
#if __has_include(<rtaudio/RtAudio.h>)
#include <rtaudio/RtAudio.h>
#elif __has_include(<RtAudio.h>)
#include <RtAudio.h>
#endif
#if defined(RTAUDIO_VERSION_MAJOR) && RTAUDIO_VERSION_MAJOR >= 6 && !defined(CI_RTAUDIO5)
#define CI_RTAUDIO5
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>
class RtAudioError : public std::runtime_error {
public:
    enum Type { WARNING, DEBUG_WARNING, UNSPECIFIED, NO_DEVICES_FOUND, INVALID_DEVICE, MEMORY_ERROR,
                INVALID_PARAMETER, INVALID_USE, DRIVER_ERROR, SYSTEM_ERROR, THREAD_ERROR };
    RtAudioError(const std::string &m, Type t = UNSPECIFIED) : std::runtime_error(m), type_(t) {}
    virtual void printMessage() const { std::cerr << '\n' << what() << "\n\n"; }
    virtual const Type &getType() const { return type_; }
    virtual const std::string getMessage() const { return what(); }
protected:
    Type type_;
};
class CiRtAudio5 : public RtAudio {
    std::vector<unsigned int> ids_;
    /* L'elenco si rilegge quando il programma chiede quanti sono, come faceva la 5. */
    unsigned int real(unsigned int n) {
        if (ids_.empty()) ids_ = getDeviceIds();
        return n < ids_.size() ? ids_[n] : 0;
    }
    unsigned int index(unsigned int id) {
        if (ids_.empty()) ids_ = getDeviceIds();
        for (unsigned int i = 0; i < ids_.size(); i++) if (ids_[i] == id) return i;
        return 0;
    }
    void check(RtAudioErrorType e) {
        if (e > RTAUDIO_WARNING) throw RtAudioError(getErrorText(), (RtAudioError::Type)e);
    }
public:
    typedef void (*Errors5)(RtAudioError::Type type, const std::string &text);
    struct DeviceInfo : RtAudio::DeviceInfo {
        bool probed;
        DeviceInfo() : probed(false) {}
        DeviceInfo(const RtAudio::DeviceInfo &d) : RtAudio::DeviceInfo(d), probed(true) {}
    };
    CiRtAudio5(RtAudio::Api api = UNSPECIFIED) : RtAudio(api) {}
    unsigned int getDeviceCount() { ids_ = getDeviceIds(); return (unsigned int)ids_.size(); }
    DeviceInfo getDeviceInfo(unsigned int n) {
        unsigned int id = real(n);
        return id ? DeviceInfo(RtAudio::getDeviceInfo(id)) : DeviceInfo();
    }
    unsigned int getDefaultOutputDevice() { return index(RtAudio::getDefaultOutputDevice()); }
    unsigned int getDefaultInputDevice() { return index(RtAudio::getDefaultInputDevice()); }
    void openStream(RtAudio::StreamParameters *out, RtAudio::StreamParameters *in, RtAudioFormat format, unsigned int rate,
                    unsigned int *frames, RtAudioCallback callback, void *data = NULL, RtAudio::StreamOptions *options = NULL,
                    Errors5 errors = NULL) {
        RtAudio::StreamParameters o, i;
        if (out) { o = *out; o.deviceId = real(o.deviceId); }
        if (in) { i = *in; i.deviceId = real(i.deviceId); }
        if (errors) setErrorCallback([errors](RtAudioErrorType t, const std::string &m) { errors((RtAudioError::Type)t, m); });
        check(RtAudio::openStream(out ? &o : NULL, in ? &i : NULL, format, rate, frames, callback, data, options));
    }
    void startStream() { check(RtAudio::startStream()); }
    void stopStream() { check(RtAudio::stopStream()); }
    void abortStream() { check(RtAudio::abortStream()); }
};
#define RtAudio CiRtAudio5
#endif
#endif
