// The playback engine: the cut as an AVFoundation composition, played and scrubbed without rendering
// it first, and read frame by frame for exports. One description (JSON, see src/engine.rs) feeds both,
// so an export is the picture that was on screen. Plain C on the outside; no Objective-C leaks out.
#import <AVFoundation/AVFoundation.h>
#import <Accelerate/Accelerate.h>
#import <CoreImage/CoreImage.h>
#import <Metal/Metal.h>
#include <math.h>
#include <pthread.h>
#include <unistd.h>

#define TICKS 240000

static CMTime ticks(int64_t t) { return CMTimeMake(t, TICKS); }
static int64_t tick(NSDictionary *d, NSString *k) { id v = d[k]; return [v isKindOfClass:NSNumber.class] ? [v longLongValue] : 0; }

// ───────────── one clip's picture ─────────────

@interface TCLayer : NSObject
@property CMPersistentTrackID track;
@property int64_t at;                    // where the clip starts on the timeline
@property int orientation;               // EXIF orientation of the source
@property BOOL fill;                     // crop to fill instead of bars
@property BOOL bars;                     // black around the picture instead of the lane below
@property(strong) CIFilter *cube;        // colour, as a lookup table
@property(strong) NSArray<NSArray<NSNumber *> *> *keys; // [ticks from clip start, scale, x, y, rotation, opacity]
@end
@implementation TCLayer
@end

@interface TCChange : NSObject // a transition between two main-track clips
@property(strong) NSString *kind;
@property int64_t at, len;
@property(strong) TCLayer *from, *into;
@end
@implementation TCChange
@end

@interface TCInstruction : NSObject <AVVideoCompositionInstruction>
@property CMTimeRange range;
@property(strong) NSArray<TCLayer *> *layers; // bottom first
@property(strong) TCChange *change;           // replaces the bottom layer while it runs
@property(strong) NSArray<NSValue *> *ids;
@property int64_t cut; // which build of the cut it belongs to; 0 when nobody keeps its pictures
@end
@implementation TCInstruction
- (CMTimeRange)timeRange { return _range; }
- (BOOL)enablePostProcessing { return NO; }
- (BOOL)containsTweening { return YES; }
- (NSArray<NSValue *> *)requiredSourceTrackIDs { return (NSArray *)_ids; }
- (CMPersistentTrackID)passthroughTrackID { return kCMPersistentTrackID_Invalid; }
@end

// ───────────── the compositor ─────────────

static CIContext *shared_context(void) {
    static CIContext *c;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        // No colour management: the numbers in the file are the numbers on screen, as ffmpeg does it.
        NSDictionary *o = @{kCIContextWorkingColorSpace : NSNull.null, kCIContextOutputColorSpace : NSNull.null, kCIContextCacheIntermediates : @NO};
        id<MTLDevice> d = MTLCreateSystemDefaultDevice();
        c = d ? [CIContext contextWithMTLDevice:d options:o] : [CIContext contextWithOptions:o];
    });
    return c;
}

// The last pictures made, by cut and moment. A stopped player hands over its newest picture late or not
// at all after a small step, so the editor takes it from here, where it is made; and since the player
// makes the next few ahead, a step forward is usually here before it is asked for.
#define KEPT 16
static struct { int64_t cut, at; CVPixelBufferRef px; } kept[KEPT];
static int kept_next;
static pthread_mutex_t kept_lock = PTHREAD_MUTEX_INITIALIZER;

static void keep(int64_t cut, int64_t at, CVPixelBufferRef px) {
    pthread_mutex_lock(&kept_lock);
    int n = kept_next;
    for (int i = 0; i < KEPT; i++) if (kept[i].px && kept[i].cut == cut && kept[i].at == at) n = i;
    if (n == kept_next) kept_next = (kept_next + 1) % KEPT;
    if (kept[n].px) CVPixelBufferRelease(kept[n].px);
    kept[n].cut = cut, kept[n].at = at, kept[n].px = CVPixelBufferRetain(px);
    pthread_mutex_unlock(&kept_lock);
}
static CVPixelBufferRef kept_at(int64_t cut, int64_t at) {
    CVPixelBufferRef px = NULL;
    pthread_mutex_lock(&kept_lock);
    for (int i = 0; i < KEPT; i++) if (kept[i].px && kept[i].cut == cut && kept[i].at == at) px = CVPixelBufferRetain(kept[i].px);
    pthread_mutex_unlock(&kept_lock);
    return px;
}
static void kept_drop(void) {
    pthread_mutex_lock(&kept_lock);
    for (int i = 0; i < KEPT; i++) if (kept[i].px) CVPixelBufferRelease(kept[i].px), kept[i].px = NULL;
    pthread_mutex_unlock(&kept_lock);
}

@interface TCCompositor : NSObject <AVVideoCompositing>
@end
@implementation TCCompositor {
    dispatch_queue_t _q;
    _Atomic(int) _epoch;
}
- (instancetype)init {
    self = [super init];
    _q = dispatch_queue_create("tcpro.compose", dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL, QOS_CLASS_USER_INTERACTIVE, 0));
    return self;
}
- (NSDictionary *)sourcePixelBufferAttributes { return @{(id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA), (id)kCVPixelBufferMetalCompatibilityKey : @YES}; }
- (NSDictionary *)requiredPixelBufferAttributesForRenderContext { return @{(id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA), (id)kCVPixelBufferMetalCompatibilityKey : @YES}; }
- (void)renderContextChanged:(AVVideoCompositionRenderContext *)c {}
- (void)cancelAllPendingVideoCompositionRequests { _epoch++; }

static CIImage *picture(AVAsynchronousVideoCompositionRequest *r, TCLayer *l, int64_t now, CGSize out) {
    CVPixelBufferRef px = [r sourceFrameByTrackID:l.track];
    if (!px) return nil;
    CIImage *i = [CIImage imageWithCVPixelBuffer:px options:@{kCIImageColorSpace : NSNull.null}];
    if (l.orientation != 1) i = [i imageByApplyingOrientation:l.orientation];
    CGRect e = i.extent;
    if (e.size.width < 1 || e.size.height < 1) return nil;
    double sx = out.width / e.size.width, sy = out.height / e.size.height;
    double s = l.fill ? MAX(sx, sy) : MIN(sx, sy);
    double scale = 1, x = 0, y = 0, rot = 0, opacity = 1;
    if (l.keys.count) {
        double v[5], t = now - l.at;
        NSArray<NSNumber *> *a = l.keys.firstObject, *b = a;
        for (NSArray<NSNumber *> *k in l.keys) {
            if (k[0].doubleValue <= t) a = k;
            b = k;
            if (k[0].doubleValue > t) break;
        }
        double span = b[0].doubleValue - a[0].doubleValue, f = span > 0 ? MIN(1, MAX(0, (t - a[0].doubleValue) / span)) : 0;
        f = f * f * (3 - 2 * f); // ease in and out, like Final Cut's smooth keyframes
        for (int n = 0; n < 5; n++) v[n] = a[n + 1].doubleValue + (b[n + 1].doubleValue - a[n + 1].doubleValue) * f;
        scale = v[0], x = v[1], y = v[2], rot = v[3], opacity = v[4];
    }
    s *= scale;
    CGAffineTransform m = CGAffineTransformMakeTranslation(-CGRectGetMidX(e), -CGRectGetMidY(e));
    m = CGAffineTransformConcat(m, CGAffineTransformMakeScale(s, s));
    if (rot) m = CGAffineTransformConcat(m, CGAffineTransformMakeRotation(-rot * M_PI / 180));
    m = CGAffineTransformConcat(m, CGAffineTransformMakeTranslation(out.width * (0.5 + x), out.height * (0.5 - y)));
    if (s < 0.75) i = [i imageBySamplingLinear]; // the mip path below costs more than it shows at preview size
    i = [i imageByApplyingTransform:m highQualityDownsample:s < 0.5];
    if (l.cube) {
        CIFilter *c = [l.cube copy];
        [c setValue:i forKey:kCIInputImageKey];
        i = c.outputImage;
    }
    if (opacity < 1) {
        double o = MAX(0, opacity);
        i = [i imageByApplyingFilter:@"CIColorMatrix" withInputParameters:@{@"inputRVector" : [CIVector vectorWithX:o Y:0 Z:0 W:0], @"inputGVector" : [CIVector vectorWithX:0 Y:o Z:0 W:0], @"inputBVector" : [CIVector vectorWithX:0 Y:0 Z:o W:0], @"inputAVector" : [CIVector vectorWithX:0 Y:0 Z:0 W:o]}];
    }
    return i;
}

static CIImage *over(CIImage *top, CIImage *bottom) { return top ? [top imageByCompositingOverImage:bottom] : bottom; }

static CIImage *dimmed(CIImage *i, double k) {
    return [i imageByApplyingFilter:@"CIColorMatrix" withInputParameters:@{@"inputRVector" : [CIVector vectorWithX:k Y:0 Z:0 W:0], @"inputGVector" : [CIVector vectorWithX:0 Y:k Z:0 W:0], @"inputBVector" : [CIVector vectorWithX:0 Y:0 Z:k W:0]}];
}

- (void)startVideoCompositionRequest:(AVAsynchronousVideoCompositionRequest *)r {
    int epoch = _epoch;
    dispatch_async(_q, ^{
        @autoreleasepool {
            if (epoch != self->_epoch) return [r finishCancelledRequest];
            CGSize out = r.renderContext.size;
            CGRect box = CGRectMake(0, 0, out.width, out.height);
            TCInstruction *ins = (TCInstruction *)r.videoCompositionInstruction;
            int64_t now = CMTimeConvertScale(r.compositionTime, TICKS, kCMTimeRoundingMethod_RoundHalfAwayFromZero).value;
            CIImage *black = [[CIImage imageWithColor:[CIColor colorWithRed:0 green:0 blue:0]] imageByCroppingToRect:box];
            CIImage *acc = black;
            NSUInteger first = 0;
            if (ins.change) {
                TCChange *c = ins.change;
                double k = MIN(1, MAX(0, (double)(now - c.at) / c.len));
                first = 1;
                if ([c.kind isEqual:@"black"]) {
                    CIImage *i = over(picture(r, k < 0.5 ? c.from : c.into, now, out), black);
                    acc = dimmed(i, fabs(2 * k - 1));
                } else {
                    CIImage *a = [over(picture(r, c.from, now, out), black) imageByCroppingToRect:box], *b = [over(picture(r, c.into, now, out), black) imageByCroppingToRect:box];
                    double edge = floor(k * out.width);
                    if ([c.kind isEqual:@"wipeleft"]) {
                        acc = over([b imageByCroppingToRect:CGRectMake(out.width - edge, 0, edge, out.height)], a);
                    } else if ([c.kind isEqual:@"slideleft"]) {
                        acc = over([a imageByApplyingTransform:CGAffineTransformMakeTranslation(-edge, 0)], [b imageByApplyingTransform:CGAffineTransformMakeTranslation(out.width - edge, 0)]);
                    } else {
                        acc = [a imageByApplyingFilter:@"CIDissolveTransition" withInputParameters:@{@"inputTargetImage" : b, @"inputTime" : @(k)}];
                    }
                }
            }
            for (NSUInteger n = first; n < ins.layers.count; n++) {
                CIImage *i = picture(r, ins.layers[n], now, out);
                if (i && n && ins.layers[n].bars) i = over(i, black);
                acc = over([i imageByCroppingToRect:box], acc);
            }
            CVPixelBufferRef dst = [r.renderContext newPixelBuffer];
            if (!dst) return [r finishWithError:[NSError errorWithDomain:@"tcpro" code:1 userInfo:nil]];
            [shared_context() render:[acc imageByCroppingToRect:box] toCVPixelBuffer:dst bounds:box colorSpace:nil];
            if (ins.cut) keep(ins.cut, now, dst);
            [r finishWithComposedVideoFrame:dst];
            CVPixelBufferRelease(dst);
        }
    });
}
@end

// ───────────── the cut ─────────────

@interface TCCut : NSObject
@property(strong) AVMutableComposition *comp;
@property(strong) AVMutableVideoComposition *video;
@property(strong) AVMutableAudioMix *mix;
@property int64_t length;
@end
@implementation TCCut
@end

static NSMutableDictionary<NSString *, AVURLAsset *> *assets(void) {
    static NSMutableDictionary *d;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ d = [NSMutableDictionary new]; });
    return d;
}

/// An opened file. Opening is the slow part (2 to 20 ms), so it is kept for as long as the file is the same.
static AVURLAsset *asset(NSString *path) {
    NSDate *m = [NSFileManager.defaultManager attributesOfItemAtPath:path error:nil].fileModificationDate;
    if (!m) return nil;
    NSString *key = [NSString stringWithFormat:@"%@|%f", path, m.timeIntervalSince1970];
    @synchronized(assets()) {
        AVURLAsset *a = assets()[key];
        if (!a) {
            a = [AVURLAsset URLAssetWithURL:[NSURL fileURLWithPath:path] options:@{AVURLAssetPreferPreciseDurationAndTimingKey : @YES}];
            assets()[key] = a;
        }
        return a;
    }
}

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
static AVAssetTrack *track(AVURLAsset *a, AVMediaType kind) { return [a tracksWithMediaType:kind].firstObject; }
#pragma clang diagnostic pop

static int orientation(CGAffineTransform t) {
    if (t.a == 0 && t.d == 0) return t.b > 0 ? (t.c > 0 ? 5 : 6) : (t.c > 0 ? 8 : 7);
    if (t.a < 0) return t.d < 0 ? 3 : 2;
    return t.d < 0 ? 4 : 1;
}

/// Put one clip on a track. `pieces` are [source ticks, source length, timeline length]: one for plain
/// speed, several for a speed ramp. Source that runs out is left empty rather than refused.
static BOOL lay(AVMutableCompositionTrack *dst, AVAssetTrack *src, int64_t at, NSArray<NSArray<NSNumber *> *> *pieces) {
    BOOL any = NO;
    CMTimeRange whole = src.timeRange;
    for (NSArray<NSNumber *> *p in pieces) {
        int64_t from = p[0].longLongValue, have = p[1].longLongValue, len = p[2].longLongValue;
        CMTimeRange want = CMTimeRangeMake(ticks(from), ticks(have));
        CMTimeRange got = CMTimeRangeGetIntersection(want, whole);
        if (CMTIMERANGE_IS_VALID(got) && CMTimeCompare(got.duration, kCMTimeZero) > 0) {
            double k = have > 0 ? (double)len / have : 1;
            CMTime lead = CMTimeSubtract(got.start, want.start);
            CMTime put = CMTimeAdd(ticks(at), len == have ? lead : CMTimeMultiplyByFloat64(lead, k));
            if ([dst insertTimeRange:got ofTrack:src atTime:put error:nil]) {
                any = YES;
                if (len != have) {
                    BOOL full = CMTimeRangeEqual(got, want);
                    [dst scaleTimeRange:CMTimeRangeMake(put, got.duration) toDuration:full ? ticks(len) : CMTimeMultiplyByFloat64(got.duration, k)];
                }
            }
        }
        at += len;
    }
    return any;
}

static TCCut *build(NSDictionary *d, int w, int h, int64_t id, NSMutableArray<NSString *> *bad) {
    // Open every file at once: one after another, a cold start on a slow disk took seconds.
    NSMutableOrderedSet<NSString *> *files = [NSMutableOrderedSet new];
    for (NSString *kind in @[ @"video", @"audio" ]) for (NSArray *lane in d[kind]) for (NSDictionary *c in lane) [files addObject:c[@"path"]];
    dispatch_apply(files.count, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t n) {
        @autoreleasepool {
            AVURLAsset *a = asset(files[n]);
            if (a) (void)track(a, AVMediaTypeVideo).preferredTransform, (void)track(a, AVMediaTypeAudio).timeRange;
        }
    });
    TCCut *cut = [TCCut new];
    cut.length = tick(d, @"length");
    AVMutableComposition *comp = cut.comp = [AVMutableComposition compositionWithURLAssetInitializationOptions:@{AVURLAssetPreferPreciseDurationAndTimingKey : @YES}];
    BOOL fill = [d[@"fit"] isEqual:@"fill"];
    NSMutableDictionary<NSString *, CIFilter *> *cubes = [NSMutableDictionary new];
    // Every lane gets two tracks used in turn: both sides of a transition can be read at once, and the
    // next clip's decoder is ready before the one playing ends.
    NSMutableArray<NSMutableArray<TCLayer *> *> *lanes = [NSMutableArray new];
    NSMutableArray<NSArray<NSArray<NSNumber *> *> *> *ends = [NSMutableArray new];
    for (NSArray *lane in d[@"video"]) {
        AVMutableCompositionTrack *pair[2] = {nil, nil};
        NSMutableArray *layers = [NSMutableArray new], *spans = [NSMutableArray new];
        NSUInteger n = 0;
        for (NSDictionary *c in lane) {
            AVURLAsset *a = asset(c[@"path"]);
            AVAssetTrack *src = a ? track(a, AVMediaTypeVideo) : nil;
            TCLayer *l = [TCLayer new];
            l.at = tick(c, @"at");
            l.fill = fill;
            l.keys = c[@"keys"];
            NSString *lut = c[@"lut"];
            if (lut.length) {
                if (!cubes[lut]) {
                    NSData *data = [NSData dataWithContentsOfFile:lut];
                    int dim = (int)lround(cbrt(data.length / 16.0));
                    if (dim >= 2 && (NSUInteger)(dim * dim * dim * 16) == data.length) cubes[lut] = [CIFilter filterWithName:@"CIColorCube" withInputParameters:@{@"inputCubeDimension" : @(dim), @"inputCubeData" : data}];
                }
                l.cube = cubes[lut];
            }
            if (src) {
                AVMutableCompositionTrack *t = pair[n % 2] ?: (pair[n % 2] = [comp addMutableTrackWithMediaType:AVMediaTypeVideo preferredTrackID:kCMPersistentTrackID_Invalid]);
                l.track = t.trackID;
                l.orientation = orientation(src.preferredTransform);
                // A clip somebody placed, or one with a see-through part, shows the lane below around it.
                l.bars = !l.keys.count && ![src hasMediaCharacteristic:AVMediaCharacteristicContainsAlphaChannel];
                if (!lay(t, src, tick(c, @"lay_at"), c[@"pieces"])) [bad addObject:c[@"path"]];
            } else {
                [bad addObject:c[@"path"]];
            }
            [layers addObject:l];
            [spans addObject:@[ @(tick(c, @"at")), @(tick(c, @"at") + tick(c, @"len")) ]];
            n++;
        }
        [lanes addObject:layers];
        [ends addObject:spans];
    }
    NSMutableArray *changes = [NSMutableArray new];
    for (NSDictionary *c in d[@"changes"]) {
        TCChange *x = [TCChange new];
        x.kind = c[@"kind"];
        x.at = tick(c, @"at");
        x.len = MAX(1, tick(c, @"len"));
        NSUInteger i = (NSUInteger)tick(c, @"into");
        if (!lanes.count || i == 0 || i >= lanes[0].count) continue;
        x.from = lanes[0][i - 1];
        x.into = lanes[0][i];
        [changes addObject:x];
    }
    // One instruction between every two moments where what is on screen changes.
    NSMutableIndexSet *marks = [NSMutableIndexSet indexSetWithIndex:0];
    [marks addIndex:(NSUInteger)cut.length];
    for (NSArray *spans in ends) for (NSArray<NSNumber *> *s in spans) for (NSNumber *v in s) if (v.longLongValue > 0 && v.longLongValue < cut.length) [marks addIndex:v.unsignedIntegerValue];
    for (TCChange *c in changes) {
        [marks addIndex:(NSUInteger)c.at];
        [marks addIndex:(NSUInteger)MIN(c.at + c.len, cut.length)];
    }
    NSMutableArray<TCInstruction *> *list = [NSMutableArray new];
    NSUInteger from = 0, to;
    while ((to = [marks indexGreaterThanIndex:from]) != NSNotFound) {
        TCInstruction *i = [TCInstruction new];
        i.cut = id;
        i.range = CMTimeRangeFromTimeToTime(ticks((int64_t)from), ticks((int64_t)to));
        NSMutableArray *show = [NSMutableArray new];
        NSMutableOrderedSet *ids = [NSMutableOrderedSet new];
        for (TCChange *c in changes) if (c.at <= (int64_t)from && c.at + c.len > (int64_t)from) i.change = c;
        for (NSUInteger k = 0; k < lanes.count; k++) {
            for (NSUInteger n = 0; n < lanes[k].count; n++) {
                NSArray<NSNumber *> *s = ends[k][n];
                if (s[0].longLongValue <= (int64_t)from && s[1].longLongValue > (int64_t)from) [show addObject:lanes[k][n]];
            }
        }
        for (TCLayer *l in show) if (l.track) [ids addObject:@(l.track)];
        if (i.change) {
            if (i.change.from.track) [ids addObject:@(i.change.from.track)];
            if (i.change.into.track) [ids addObject:@(i.change.into.track)];
        }
        i.layers = show;
        i.ids = (NSArray *)ids.array;
        [list addObject:i];
        from = to;
    }
    AVMutableVideoComposition *v = cut.video = [AVMutableVideoComposition videoComposition];
    v.customVideoCompositorClass = TCCompositor.class;
    v.frameDuration = CMTimeMake(tick(d, @"den"), (int32_t)tick(d, @"num"));
    v.renderSize = CGSizeMake(w, h);
    v.instructions = list;
    cut.mix = [AVMutableAudioMix audioMix];
    NSMutableArray *params = [NSMutableArray new];
    for (NSArray *lane in d[@"audio"]) {
        // Clips take turns on two tracks, so none ever starts right at another's end on its own track: at
        // some of those joins the system drops 61 ms and plays the rest early (measured 2026-12-16).
        // Clips at another speed have two more, the only ones that pay for keeping the pitch.
        AVMutableCompositionTrack *tracks[4] = {nil, nil, nil, nil};
        AVMutableAudioMixInputParameters *mixes[4] = {nil, nil, nil, nil};
        int64_t over[4] = {0, 0, 0, 0}; // where each track last fell silent
        NSUInteger turn = 0;
        for (NSDictionary *c in lane) {
            AVURLAsset *a = asset(c[@"path"]);
            AVAssetTrack *src = a ? track(a, AVMediaTypeAudio) : nil;
            if (!src) continue; // silence, as in the exports
            BOOL plain = YES;
            for (NSArray<NSNumber *> *q in c[@"pieces"]) if (q[1].longLongValue != q[2].longLongValue) plain = NO;
            NSUInteger n = turn++ % 2 + (plain ? 0 : 2);
            if (!tracks[n]) {
                tracks[n] = [comp addMutableTrackWithMediaType:AVMediaTypeAudio preferredTrackID:kCMPersistentTrackID_Invalid];
                mixes[n] = [AVMutableAudioMixInputParameters audioMixInputParametersWithTrack:tracks[n]];
                mixes[n].audioTimePitchAlgorithm = plain ? AVAudioTimePitchAlgorithmVarispeed : AVAudioTimePitchAlgorithmSpectral;
                [params addObject:mixes[n]];
            }
            AVMutableAudioMixInputParameters *p = mixes[n];
            int64_t at = tick(c, @"at");
            lay(tracks[n], src, at, c[@"pieces"]);
            // [ticks from clip start, gain] with a straight line between them
            NSArray<NSArray<NSNumber *> *> *g = c[@"gains"];
            // The system glides to a new volume in about 15 ms, from full where none was set. So the clip's first level is
            // set while the track is still silent: a quiet clip or a fade in otherwise opened loud, with a click.
            if (g.count) [p setVolume:g[0][1].floatValue atTime:ticks(over[n])];
            for (NSUInteger k = 0; k + 1 < g.count; k++) {
                if (g[k + 1][0].longLongValue > g[k][0].longLongValue)
                    [p setVolumeRampFromStartVolume:g[k][1].floatValue toEndVolume:g[k + 1][1].floatValue timeRange:CMTimeRangeFromTimeToTime(ticks(at + g[k][0].longLongValue), ticks(at + g[k + 1][0].longLongValue))];
            }
            over[n] = at;
            for (NSArray<NSNumber *> *q in c[@"pieces"]) over[n] += q[2].longLongValue;
        }
    }
    cut.mix.inputParameters = params;
    return cut;
}

// ───────────── the player ─────────────

typedef struct {
    void *player, *item, *output, *cut;
    int64_t id;
    int muted;
} tc_engine;

static NSDictionary *parse(const char *json) {
    NSData *d = [NSData dataWithBytesNoCopy:(void *)json length:strlen(json) freeWhenDone:NO];
    id o = [NSJSONSerialization JSONObjectWithData:d options:0 error:nil];
    return [o isKindOfClass:NSDictionary.class] ? o : nil;
}

static void set(void **slot, id v) {
    if (*slot) CFRelease(*slot);
    *slot = v ? (void *)CFBridgingRetain(v) : NULL;
}
#define PLAYER ((__bridge AVPlayer *)e->player)
#define ITEM ((__bridge AVPlayerItem *)e->item)
#define OUTPUT ((__bridge AVPlayerItemVideoOutput *)e->output)

tc_engine *tc_new(int muted) {
    @autoreleasepool {
        tc_engine *e = calloc(1, sizeof *e);
        AVPlayer *p = [AVPlayer new];
        p.automaticallyWaitsToMinimizeStalling = NO;
        p.actionAtItemEnd = AVPlayerActionAtItemEndPause;
        p.preventsDisplaySleepDuringVideoPlayback = NO;
        p.volume = muted ? 0 : 1;
        e->muted = muted;
        set(&e->player, p);
        return e;
    }
}

void tc_free(tc_engine *e) {
    if (!e) return;
    @autoreleasepool {
        [PLAYER pause];
        [PLAYER replaceCurrentItemWithPlayerItem:nil];
        set(&e->output, nil), set(&e->item, nil), set(&e->cut, nil), set(&e->player, nil);
    }
    free(e);
}

/// Take a new version of the cut at a picture size. Returns how many files could not be read; their
/// paths go to `err`, one a line. Nothing is rendered: this is bookkeeping, a few milliseconds.
int tc_load(tc_engine *e, const char *json, int w, int h, char *err, int errlen) {
    @autoreleasepool {
        NSDictionary *d = parse(json);
        if (err && errlen) err[0] = 0;
        if (!d) return -1;
        NSMutableArray *bad = [NSMutableArray new];
        kept_drop();
        TCCut *cut = build(d, w, h, ++e->id, bad);
        if (err && bad.count) strlcpy(err, [[[NSOrderedSet orderedSetWithArray:bad].array componentsJoinedByString:@"\n"] UTF8String], (size_t)errlen);
        AVPlayerItem *i = [AVPlayerItem playerItemWithAsset:[cut.comp copy]];
        i.videoComposition = cut.video;
        i.audioMix = cut.mix;
        i.audioTimePitchAlgorithm = AVAudioTimePitchAlgorithmSpectral;
        AVPlayerItemVideoOutput *o = [[AVPlayerItemVideoOutput alloc] initWithPixelBufferAttributes:@{(id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA)}];
        o.suppressesPlayerRendering = YES;
        [i addOutput:o];
        [PLAYER replaceCurrentItemWithPlayerItem:i];
        set(&e->cut, cut), set(&e->item, i), set(&e->output, o);
        return (int)bad.count;
    }
}

/// 0 not ready yet, 1 ready, 2 failed (reason in err).
int tc_status(tc_engine *e, char *err, int errlen) {
    @autoreleasepool {
        if (!e->item) return 0;
        AVPlayerItemStatus s = ITEM.status;
        if (s == AVPlayerItemStatusFailed && err) strlcpy(err, ITEM.error.localizedDescription.UTF8String ?: "unknown", (size_t)errlen);
        return (int)s;
    }
}

/// Go to an exact moment. `done` is called with `ctx` and whether it got there (a newer seek replaces it).
void tc_seek(tc_engine *e, int64_t at, void (*done)(void *, int), void *ctx) {
    @autoreleasepool {
        [ITEM seekToTime:ticks(at) toleranceBefore:kCMTimeZero toleranceAfter:kCMTimeZero completionHandler:^(BOOL ok) { if (done) done(ctx, ok); }];
    }
}

void tc_play(tc_engine *e, float rate) {
    @autoreleasepool {
        // Start on the clock a moment from now instead of whenever the sound path says it is ready: that
        // took 200 ms to the first moving picture, this takes 100 with the sound still in step.
        CMTime soon = CMTimeAdd(CMClockGetTime(CMClockGetHostTimeClock()), CMTimeMake(60, 1000));
        [PLAYER setRate:rate time:kCMTimeInvalid atHostTime:soon];
    }
}
/// Change the speed of a player that is already running (forward speeds only: the system's reverse draws one picture in five on this footage). Nothing waits for the clock.
void tc_set_rate(tc_engine *e, float rate) {
    @autoreleasepool { PLAYER.rate = rate; }
}
void tc_pause(tc_engine *e) {
    @autoreleasepool { [PLAYER pause]; }
}
/// Fill the decoders at the playhead so the next play starts at once.
void tc_preroll(tc_engine *e) {
    @autoreleasepool {
        if (PLAYER.rate == 0 && PLAYER.status == AVPlayerStatusReadyToPlay && ITEM.status == AVPlayerItemStatusReadyToPlay) [PLAYER prerollAtRate:1 completionHandler:nil];
    }
}
double tc_rate(tc_engine *e) {
    @autoreleasepool { return PLAYER.rate; }
}
int64_t tc_time(tc_engine *e) {
    @autoreleasepool { return e->item ? CMTimeConvertScale(ITEM.currentTime, TICKS, kCMTimeRoundingMethod_Default).value : 0; }
}

static void rgba(CVPixelBufferRef b, uint8_t *out, int w, int h) {
    CVPixelBufferLockBaseAddress(b, kCVPixelBufferLock_ReadOnly);
    vImage_Buffer s = {CVPixelBufferGetBaseAddress(b), (vImagePixelCount)MIN(h, (int)CVPixelBufferGetHeight(b)), (vImagePixelCount)MIN(w, (int)CVPixelBufferGetWidth(b)), CVPixelBufferGetBytesPerRow(b)};
    vImage_Buffer d = {out, s.height, s.width, (size_t)w * 4};
    const uint8_t map[4] = {2, 1, 0, 3};
    vImagePermuteChannels_ARGB8888(&s, &d, map, kvImageDoNotTile);
    CVPixelBufferUnlockBaseAddress(b, kCVPixelBufferLock_ReadOnly);
}

/// The picture of exactly this moment, if it has been made. For a stopped player.
int tc_still(tc_engine *e, uint8_t *out, int w, int h, int64_t at) {
    @autoreleasepool {
        CVPixelBufferRef b = kept_at(e->id, at);
        if (!b) return 0;
        rgba(b, out, w, h);
        CVPixelBufferRelease(b);
        return 1;
    }
}

/// The picture due now, if it is a new one: RGBA, w by h. Returns 1 and its timeline moment.
int tc_frame(tc_engine *e, uint8_t *out, int w, int h, int64_t *at) {
    @autoreleasepool {
        if (!e->output) return 0;
        CMTime t = [OUTPUT itemTimeForHostTime:CACurrentMediaTime()];
        if (PLAYER.rate == 0 || ![OUTPUT hasNewPixelBufferForItemTime:t]) return 0;
        CMTime shown = kCMTimeInvalid;
        CVPixelBufferRef b = [OUTPUT copyPixelBufferForItemTime:t itemTimeForDisplay:&shown];
        if (!b) return 0;
        rgba(b, out, w, h);
        CVPixelBufferRelease(b);
        *at = CMTimeConvertScale(CMTIME_IS_VALID(shown) ? shown : t, TICKS, kCMTimeRoundingMethod_RoundHalfAwayFromZero).value;
        return 1;
    }
}

/// Whether the system can read a file's picture or sound (1 picture, 2 sound, 0 neither), and 4 when the picture has a see-through part.
int tc_reads(const char *path) {
    @autoreleasepool {
        AVURLAsset *a = asset(@(path));
        if (!a) return 0;
        AVAssetTrack *v = track(a, AVMediaTypeVideo), *s = track(a, AVMediaTypeAudio);
        return (v.isDecodable ? 1 : 0) | (s.isDecodable ? 2 : 0) | ([v hasMediaCharacteristic:AVMediaCharacteristicContainsAlphaChannel] ? 4 : 0);
    }
}

// ───────────── the main thread's loop ─────────────

static void nothing(void *x) {}

/// AVFoundation answers through the main thread's run loop, so the main thread runs one while the
/// editor works on another thread. Sleeps until something happens; ends at tc_loop_end.
void tc_loop(const _Atomic int *over) {
    CFRunLoopSourceContext c = {.perform = nothing};
    CFRunLoopSourceRef s = CFRunLoopSourceCreate(NULL, 0, &c); // a loop with no source returns at once
    CFRunLoopAddSource(CFRunLoopGetMain(), s, kCFRunLoopDefaultMode);
    while (!*over) @autoreleasepool { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 1e10, true); }
    CFRunLoopRemoveSource(CFRunLoopGetMain(), s, kCFRunLoopDefaultMode);
    CFRelease(s);
}
void tc_loop_end(_Atomic int *over) {
    *over = 1;
    // Queued as a block, so it also ends a loop that has not started yet.
    CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopDefaultMode, ^{ CFRunLoopStop(CFRunLoopGetMain()); });
    CFRunLoopWakeUp(CFRunLoopGetMain());
}

// ───────────── exports ─────────────

static int put(int fd, const uint8_t *b, size_t n) {
    while (n) {
        ssize_t k = write(fd, b, n);
        if (k <= 0) return 0;
        b += k, n -= (size_t)k;
    }
    return 1;
}

/// A reader for the cut from `from` on, started. Nil with `error` set when the system would not.
static AVAssetReader *reader(TCCut *cut, NSArray *tracks, int video, int64_t from, NSError **error) {
    AVAssetReader *r = [AVAssetReader assetReaderWithAsset:cut.comp error:error];
    if (!r) return nil;
    AVAssetReaderOutput *o;
    if (video) {
        AVAssetReaderVideoCompositionOutput *v = [AVAssetReaderVideoCompositionOutput assetReaderVideoCompositionOutputWithVideoTracks:tracks videoSettings:@{(id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA)}];
        v.videoComposition = cut.video;
        o = v;
    } else {
        AVAssetReaderAudioMixOutput *a = [AVAssetReaderAudioMixOutput assetReaderAudioMixOutputWithAudioTracks:tracks audioSettings:@{AVFormatIDKey : @(kAudioFormatLinearPCM), AVSampleRateKey : @48000, AVNumberOfChannelsKey : @2, AVLinearPCMBitDepthKey : @32, AVLinearPCMIsFloatKey : @YES, AVLinearPCMIsNonInterleaved : @NO, AVLinearPCMIsBigEndianKey : @NO}];
        a.audioMix = cut.mix;
        o = a;
    }
    o.alwaysCopiesSampleData = NO;
    [r addOutput:o];
    r.timeRange = CMTimeRangeMake(ticks(from), ticks(cut.length - from));
    if ([r startReading]) return r;
    *error = r.error;
    return nil;
}

/// Write the cut to `fd`: every frame from `from` on as RGBA (`video` set), or the mixed sound as
/// 48 kHz stereo f32. `tick` hears about every frame; returning 0 from it stops. Returns 0 when done.
///
/// Apple's reader can wait on itself for ever when it starts at certain moments inside a speed ramp (macOS 27.2: the
/// same start, every time; its neighbours are fine). So somebody watches it: when no picture comes it is given up and
/// another starts a frame earlier, and the pictures already written are passed over.
int tc_render(const char *json, int w, int h, int64_t from, int64_t frames, int video, int fd, int (*heard)(void *, int64_t), void *ctx, char *err, int errlen) {
    @autoreleasepool {
        NSDictionary *d = parse(json);
        NSMutableArray *bad = [NSMutableArray new];
        TCCut *cut = d ? build(d, w, h, 0, bad) : nil;
        NSString *why = nil;
        if (!cut) why = @"the cut could not be read";
        if (video && bad.count) why = [@"cannot read " stringByAppendingString:bad[0]];
        NSArray *tracks = nil;
        if (!why) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            tracks = [cut.comp tracksWithMediaType:video ? AVMediaTypeVideo : AVMediaTypeAudio];
#pragma clang diagnostic pop
            if (!tracks.count) return video ? -2 : 1; // nothing of that kind in the cut
        }
        uint8_t *buf = video && !why ? malloc((size_t)w * h * 4) : NULL;
        int64_t n = 0, ft = d ? TICKS * tick(d, @"den") / MAX(1, tick(d, @"num")) : 1;
        BOOL again = !why;
        for (int tries = 0; again && !why; tries++) {
            again = NO;
            NSError *error = nil;
            int64_t start = video ? MAX(0, from + n * ft - tries * ft) : from;
            AVAssetReader *r = reader(cut, tracks, video, start, &error);
            if (!r) {
                why = error.localizedDescription ?: @"the system reader would not start";
                break;
            }
            AVAssetReaderOutput *o = r.outputs[0];
            // One still is drawn in a third of a second; a long export on a busy Mac may take its time over one picture.
            double patience = video && frames == 1 ? 1.5 * (1 << MIN(tries, 4)) : 45;
            __block _Atomic int64_t alive = (int64_t)clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
            __block _Atomic int stuck = 0;
            dispatch_source_t watch = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0));
            dispatch_source_set_timer(watch, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC / 4), NSEC_PER_SEC / 4, NSEC_PER_SEC / 20);
            dispatch_source_set_event_handler(watch, ^{
                int64_t since = alive;
                if (since && (int64_t)clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - since > patience * 1e9 && !stuck) {
                    stuck = 1;
                    [r cancelReading];
                }
            });
            dispatch_resume(watch);
            while (!why && n < frames) {
                @autoreleasepool {
                    alive = (int64_t)clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                    CMSampleBufferRef s = [o copyNextSampleBuffer];
                    alive = 0; // writing it out may wait on the encoder: that is not the reader's fault
                    if (!s) break;
                    BOOL ok = YES;
                    if (video) {
                        CVPixelBufferRef b = CMSampleBufferGetImageBuffer(s);
                        int64_t late = CMTimeConvertScale(CMSampleBufferGetPresentationTimeStamp(s), TICKS, kCMTimeRoundingMethod_RoundHalfAwayFromZero).value - from + ft / 2;
                        int64_t at = late < 0 ? -1 : late / ft;
                        if (b && (at >= n || n == 0)) rgba(b, buf, w, h);
                        // One picture a frame, whatever the reader's own timing does.
                        while (ok && n <= at && n < frames) {
                            ok = put(fd, buf, (size_t)w * h * 4);
                            n++;
                        }
                    } else {
                        CMBlockBufferRef b = CMSampleBufferGetDataBuffer(s);
                        size_t len = b ? CMBlockBufferGetDataLength(b) : 0, off = 0;
                        while (ok && off < len) {
                            char *p;
                            size_t part;
                            if (CMBlockBufferGetDataPointer(b, off, &part, NULL, &p) != noErr) break;
                            ok = put(fd, (uint8_t *)p, part);
                            off += part;
                        }
                        n = (int64_t)((CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(s)) * TICKS - from) / ft);
                    }
                    CFRelease(s);
                    if (!ok) why = @"the writer closed early";
                    else if (heard && !heard(ctx, n)) why = @"stopped";
                }
            }
            dispatch_source_cancel(watch);
            if (!why && stuck && n < frames) {
                // Sound cannot be taken up again in the middle without a click, so it says so instead.
                if (video && tries < 5) again = YES;
                else why = @"the system reader stopped answering";
            } else if (!why && r.status == AVAssetReaderStatusFailed) why = r.error.localizedDescription ?: @"reading failed";
            [r cancelReading];
        }
        // A last picture shorter than a frame is still a frame.
        while (!why && video && n > 0 && n < frames && put(fd, buf, (size_t)w * h * 4)) n++;
        free(buf);
        if (why && err) strlcpy(err, why.UTF8String, (size_t)errlen);
        return why ? -1 : 0;
    }
}
