#import "apple_media.h"
#import <AVFoundation/AVFoundation.h>

@interface GCCamera : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate>
@property(nonatomic, strong) AVCaptureSession *session;
@property(nonatomic, strong) AVCaptureVideoDataOutput *output;
@property(nonatomic, strong) dispatch_queue_t queue;
@property(nonatomic) GCWantFrame wantFrame;
@property(nonatomic) GCVideoFrame frame;
@property(nonatomic) void *context;
@end

@implementation GCCamera
- (void)captureOutput:(AVCaptureOutput *)output
didOutputSampleBuffer:(CMSampleBufferRef)sample
       fromConnection:(AVCaptureConnection *)connection {
    (void)output;
    (void)connection;
    if (self.frame && self.wantFrame(self.context)) {
        gc_video(sample, self.frame, self.context);
    }
}
@end

static NSArray<AVCaptureDevice *> *gc_camera_devices(void) {
    return [AVCaptureDeviceDiscoverySession
        discoverySessionWithDeviceTypes:@[AVCaptureDeviceTypeBuiltInWideAngleCamera,
                                          AVCaptureDeviceTypeExternal,
                                          AVCaptureDeviceTypeContinuityCamera]
                              mediaType:AVMediaTypeVideo
                               position:AVCaptureDevicePositionUnspecified].devices;
}

void gc_list_cameras(GCCameraDevice device, void *context) {
    @autoreleasepool {
        for (AVCaptureDevice *camera in gc_camera_devices()) {
            device(context, camera.uniqueID.UTF8String, camera.localizedName.UTF8String);
        }
    }
}

static bool gc_camera_authorized(void) {
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
    if (status != AVAuthorizationStatusNotDetermined) {
        return status == AVAuthorizationStatusAuthorized;
    }
    dispatch_semaphore_t ready = dispatch_semaphore_create(0);
    __block BOOL granted = NO;
    [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo completionHandler:^(BOOL allowed) {
        granted = allowed;
        dispatch_semaphore_signal(ready);
    }];
    return dispatch_semaphore_wait(ready, dispatch_time(DISPATCH_TIME_NOW, 12 * NSEC_PER_SEC)) == 0 &&
        granted;
}

static AVCaptureDevice *gc_select_camera(const char *uid) {
    if (!uid) {
        return [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo];
    }
    NSString *identifier = [NSString stringWithUTF8String:uid];
    for (AVCaptureDevice *device in gc_camera_devices()) {
        if ([device.uniqueID isEqualToString:identifier]) {
            return device;
        }
    }
    return nil;
}

static void gc_camera_select_preset(AVCaptureSession *session, uint32_t width, uint32_t height) {
    NSMutableArray<AVCaptureSessionPreset> *candidates = [NSMutableArray array];
    if (width >= 3840 || height >= 2160) {
        [candidates addObject:AVCaptureSessionPreset3840x2160];
        [candidates addObject:AVCaptureSessionPreset1920x1080];
        [candidates addObject:AVCaptureSessionPreset1280x720];
    } else if (width >= 1920 || height >= 1080) {
        [candidates addObject:AVCaptureSessionPreset1920x1080];
        [candidates addObject:AVCaptureSessionPreset1280x720];
        [candidates addObject:AVCaptureSessionPreset960x540];
    } else if (width >= 1280 || height >= 720) {
        [candidates addObject:AVCaptureSessionPreset1280x720];
        [candidates addObject:AVCaptureSessionPreset960x540];
        [candidates addObject:AVCaptureSessionPreset640x480];
    } else if (width >= 960 || height >= 540) {
        [candidates addObject:AVCaptureSessionPreset960x540];
        [candidates addObject:AVCaptureSessionPreset1280x720];
        [candidates addObject:AVCaptureSessionPreset640x480];
    } else {
        [candidates addObject:AVCaptureSessionPreset640x480];
        [candidates addObject:AVCaptureSessionPreset960x540];
        [candidates addObject:AVCaptureSessionPreset1280x720];
    }
    [candidates addObject:AVCaptureSessionPresetHigh];
    [candidates addObject:AVCaptureSessionPresetMedium];
    for (AVCaptureSessionPreset preset in candidates) {
        if ([session canSetSessionPreset:preset]) {
            session.sessionPreset = preset;
            return;
        }
    }
}

static void gc_camera_configure_rate(AVCaptureDevice *device, uint32_t fps) {
    if (![device lockForConfiguration:nil]) {
        return;
    }
    int32_t targetFps = (fps > 0 && fps <= 240) ? (int32_t)fps : 30;
    double target = (double)targetFps;
    AVFrameRateRange *bestRange = nil;
    double bestDistance = INFINITY;
    for (AVFrameRateRange *range in device.activeFormat.videoSupportedFrameRateRanges) {
        double clamped = fmin(fmax(target, range.minFrameRate), range.maxFrameRate);
        double distance = fabs(clamped - target);
        if (!bestRange || distance < bestDistance ||
            (distance == bestDistance && range.maxFrameRate > bestRange.maxFrameRate)) {
            bestRange = range;
            bestDistance = distance;
        }
    }
    if (bestRange) {
        CMTime duration;
        if (target <= bestRange.minFrameRate) {
            duration = bestRange.maxFrameDuration;
        } else if (target >= bestRange.maxFrameRate) {
            duration = bestRange.minFrameDuration;
        } else {
            duration = CMTimeMake(1, targetFps);
            if (CMTimeCompare(duration, bestRange.minFrameDuration) < 0) {
                duration = bestRange.minFrameDuration;
            }
            if (CMTimeCompare(duration, bestRange.maxFrameDuration) > 0) {
                duration = bestRange.maxFrameDuration;
            }
        }
        if (CMTIME_IS_VALID(duration)) {
            device.activeVideoMinFrameDuration = duration;
            device.activeVideoMaxFrameDuration = duration;
        }
    }
    [device unlockForConfiguration];
}

void *gc_camera_start(const char *uid, uint32_t width, uint32_t height, uint32_t fps,
                      GCWantFrame want, GCVideoFrame frame, void *context,
                      char *error, size_t error_len) {
    @autoreleasepool {
        AVCaptureDevice *device = gc_select_camera(uid);
        if (!device) {
            gc_error(error, error_len, @"No camera was detected");
            return NULL;
        }
        if (!gc_camera_authorized()) {
            gc_error(error, error_len,
                     @"Allow Gravecord to use the camera in System Settings > Privacy & Security > Camera");
            return NULL;
        }
        NSError *nativeError = nil;
        AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:&nativeError];
        if (!input) {
            gc_error(error, error_len, nativeError.localizedDescription ?: @"The camera could not open");
            return NULL;
        }
        GCCamera *capture = [GCCamera new];
        capture.session = [AVCaptureSession new];
        capture.output = [AVCaptureVideoDataOutput new];
        capture.queue = dispatch_queue_create("gravecord.media.camera", DISPATCH_QUEUE_SERIAL);
        capture.output.videoSettings = @{(NSString *)kCVPixelBufferPixelFormatTypeKey:
                                             @(kCVPixelFormatType_32BGRA)};
        capture.output.alwaysDiscardsLateVideoFrames = YES;
        [capture.session beginConfiguration];
        if ([capture.session canAddInput:input]) {
            [capture.session addInput:input];
        }
        if (capture.session.inputs.count == 0 || ![capture.session canAddOutput:capture.output]) {
            [capture.session commitConfiguration];
            gc_error(error, error_len, @"The camera does not support the requested capture format");
            return NULL;
        }
        [capture.session addOutput:capture.output];
        gc_camera_select_preset(capture.session, width, height);
        [capture.session commitConfiguration];
        AVCaptureConnection *connection = [capture.output connectionWithMediaType:AVMediaTypeVideo];
        if (connection.isVideoMirroringSupported) {
            connection.automaticallyAdjustsVideoMirroring = NO;
            connection.videoMirrored = NO;
        }
        gc_camera_configure_rate(device, fps);
        capture.wantFrame = want;
        capture.frame = frame;
        capture.context = context;
        [capture.output setSampleBufferDelegate:capture queue:capture.queue];
        [capture.session startRunning];
        if (!capture.session.isRunning) {
            [capture.output setSampleBufferDelegate:nil queue:NULL];
            dispatch_sync(capture.queue, ^{ capture.frame = NULL; });
            gc_error(error, error_len, @"The camera could not start");
            return NULL;
        }
        return (__bridge_retained void *)capture;
    }
}

void gc_camera_stop(void *handle) {
    @autoreleasepool {
        GCCamera *capture = (__bridge_transfer GCCamera *)handle;
        [capture.output setSampleBufferDelegate:nil queue:NULL];
        dispatch_sync(capture.queue, ^{ capture.frame = NULL; });
        [capture.session stopRunning];
    }
}
