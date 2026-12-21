#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

typedef bool (*GCWantFrame)(void *context);
typedef void (*GCVideoFrame)(void *context, const uint8_t *data, size_t len,
                             size_t width, size_t height, size_t stride);
typedef void (*GCCameraDevice)(void *context, const char *uid, const char *name);
typedef void (*GCScreenSource)(void *context, uint32_t id, bool window, const char *name,
                               uint32_t width, uint32_t height, uint32_t refresh, uint32_t pid);
typedef void (*GCAudioFrame)(void *context, const float *first, const float *second, size_t frames);
typedef void (*GCScreenConcealed)(void *context, bool concealed);
typedef void (*GCScreenClosed)(void *context, const char *reason, bool user_stopped);

static inline void gc_error(char *output, size_t capacity, NSString *message) {
    if (capacity > 0) {
        snprintf(output, capacity, "%s", message.UTF8String ?: "Unknown media error");
    }
}

static inline bool gc_video(CMSampleBufferRef sample, GCVideoFrame callback, void *context) {
    CVPixelBufferRef pixels = CMSampleBufferGetImageBuffer(sample);
    if (!pixels || CVPixelBufferGetPixelFormatType(pixels) != kCVPixelFormatType_32BGRA ||
        CVPixelBufferLockBaseAddress(pixels, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        return false;
    }
    const uint8_t *base = CVPixelBufferGetBaseAddress(pixels);
    size_t height = CVPixelBufferGetHeight(pixels);
    size_t stride = CVPixelBufferGetBytesPerRow(pixels);
    if (base) {
        callback(context, base, height * stride, CVPixelBufferGetWidth(pixels), height, stride);
    }
    CVPixelBufferUnlockBaseAddress(pixels, kCVPixelBufferLock_ReadOnly);
    return base != NULL;
}
