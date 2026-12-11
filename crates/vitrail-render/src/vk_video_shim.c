/*
 * Clean-room C99 bridge between Vitrail's shared wgpu/ash VkDevice and
 * FFmpeg's libavutil/hwcontext_vulkan.h.
 *
 * Compiled against the host's installed FFmpeg + Vulkan headers so struct
 * layouts (AVVulkanDeviceContext / AVVkFrame) always match the linked ABI
 * across FFmpeg 7 / 8 / 9+ without hardcoded Rust FFI struct definitions.
 */

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <libavutil/buffer.h>
#include <libavutil/frame.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_vulkan.h>
#include <libavutil/pixfmt.h>
#include <vulkan/vulkan.h>

typedef void (*VitrailQueueLockFn)(void *user_ctx, uint32_t queue_family, uint32_t index);

typedef struct VitrailVkQueueFamilySpec {
    int32_t idx;
    int32_t num;
    uint32_t flags;
    uint32_t video_caps;
} VitrailVkQueueFamilySpec;

typedef struct VitrailVkDeviceBridgeParams {
    PFN_vkGetInstanceProcAddr get_proc_addr;
    VkInstance inst;
    VkPhysicalDevice phys_dev;
    VkDevice act_dev;
    const char *const *enabled_inst_extensions;
    int32_t nb_enabled_inst_extensions;
    const char *const *enabled_dev_extensions;
    int32_t nb_enabled_dev_extensions;
    const VitrailVkQueueFamilySpec *qf;
    int32_t nb_qf;
    void *queue_lock_user_ctx;
    VitrailQueueLockFn lock_queue_cb;
    VitrailQueueLockFn unlock_queue_cb;
    uint32_t has_sync2;
    uint32_t has_timeline_sem;
    uint32_t has_ycbcr;
} VitrailVkDeviceBridgeParams;

typedef struct VitrailQueueLockUserData {
    void *user_ctx;
    VitrailQueueLockFn lock_cb;
    VitrailQueueLockFn unlock_cb;
} VitrailQueueLockUserData;

static void vitrail_hwdev_free(AVHWDeviceContext *ctx) {
    if (ctx && ctx->user_opaque) {
        free(ctx->user_opaque);
        ctx->user_opaque = NULL;
    }
}

#if defined(FF_API_VULKAN_SYNC_QUEUES) && FF_API_VULKAN_SYNC_QUEUES
static void vitrail_vk_lock_queue(AVHWDeviceContext *ctx, uint32_t qf, uint32_t idx) {
    if (!ctx || !ctx->user_opaque) {
        return;
    }
    VitrailQueueLockUserData *ud = (VitrailQueueLockUserData *)ctx->user_opaque;
    if (ud->lock_cb) {
        ud->lock_cb(ud->user_ctx, qf, idx);
    }
}

static void vitrail_vk_unlock_queue(AVHWDeviceContext *ctx, uint32_t qf, uint32_t idx) {
    if (!ctx || !ctx->user_opaque) {
        return;
    }
    VitrailQueueLockUserData *ud = (VitrailQueueLockUserData *)ctx->user_opaque;
    if (ud->unlock_cb) {
        ud->unlock_cb(ud->user_ctx, qf, idx);
    }
}
#endif

AVBufferRef *vitrail_vk_create_hw_device_ctx(const VitrailVkDeviceBridgeParams *p) {
    if (!p || !p->inst || !p->phys_dev || !p->act_dev || p->nb_qf <= 0 || p->nb_qf > 64) {
        return NULL;
    }

    AVBufferRef *dev_ref = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_VULKAN);
    if (!dev_ref) {
        return NULL;
    }

    AVHWDeviceContext *hwdev = (AVHWDeviceContext *)dev_ref->data;
    AVVulkanDeviceContext *vkctx = (AVVulkanDeviceContext *)hwdev->hwctx;

    VitrailQueueLockUserData *ud = (VitrailQueueLockUserData *)calloc(1, sizeof(*ud));
    if (!ud) {
        av_buffer_unref(&dev_ref);
        return NULL;
    }
    ud->user_ctx = p->queue_lock_user_ctx;
    ud->lock_cb = p->lock_queue_cb;
    ud->unlock_cb = p->unlock_queue_cb;
    hwdev->user_opaque = ud;
    hwdev->free = vitrail_hwdev_free;

    vkctx->alloc = NULL;
    vkctx->get_proc_addr = p->get_proc_addr;
    vkctx->inst = p->inst;
    vkctx->phys_dev = p->phys_dev;
    vkctx->act_dev = p->act_dev;
    vkctx->enabled_inst_extensions = p->enabled_inst_extensions;
    vkctx->nb_enabled_inst_extensions = p->nb_enabled_inst_extensions;
    vkctx->enabled_dev_extensions = p->enabled_dev_extensions;
    vkctx->nb_enabled_dev_extensions = p->nb_enabled_dev_extensions;

#if defined(FF_API_VULKAN_SYNC_QUEUES) && FF_API_VULKAN_SYNC_QUEUES
    vkctx->lock_queue = vitrail_vk_lock_queue;
    vkctx->unlock_queue = vitrail_vk_unlock_queue;
#endif

    vkctx->nb_qf = p->nb_qf;
    for (int32_t i = 0; i < p->nb_qf; i++) {
        vkctx->qf[i].idx = p->qf[i].idx;
        vkctx->qf[i].num = p->qf[i].num;
        vkctx->qf[i].flags = (VkQueueFlagBits)p->qf[i].flags;
        vkctx->qf[i].video_caps = (VkVideoCodecOperationFlagBitsKHR)p->qf[i].video_caps;
    }

    /* Populate feature chain read during av_hwdevice_ctx_init(). */
    VkPhysicalDeviceSamplerYcbcrConversionFeatures ycbcr_feat;
    memset(&ycbcr_feat, 0, sizeof(ycbcr_feat));
    ycbcr_feat.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SAMPLER_YCBCR_CONVERSION_FEATURES;
    ycbcr_feat.samplerYcbcrConversion = p->has_ycbcr ? VK_TRUE : VK_FALSE;

    VkPhysicalDeviceTimelineSemaphoreFeatures timeline_feat;
    memset(&timeline_feat, 0, sizeof(timeline_feat));
    timeline_feat.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES;
    timeline_feat.timelineSemaphore = p->has_timeline_sem ? VK_TRUE : VK_FALSE;
    timeline_feat.pNext = &ycbcr_feat;

    VkPhysicalDeviceSynchronization2Features sync2_feat;
    memset(&sync2_feat, 0, sizeof(sync2_feat));
    sync2_feat.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SYNCHRONIZATION_2_FEATURES;
    sync2_feat.synchronization2 = p->has_sync2 ? VK_TRUE : VK_FALSE;
    sync2_feat.pNext = &timeline_feat;

    memset(&vkctx->device_features, 0, sizeof(vkctx->device_features));
    vkctx->device_features.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2;
    vkctx->device_features.pNext = &sync2_feat;

    int ret = av_hwdevice_ctx_init(dev_ref);
    /* Clear stack pointers from pNext after init has copied feature flags. */
    vkctx->device_features.pNext = NULL;

    if (ret < 0) {
        av_buffer_unref(&dev_ref);
        return NULL;
    }
    return dev_ref;
}

typedef struct VitrailVkFrameLockInfo {
    int32_t sw_format;
    int32_t width;
    int32_t height;
    int32_t num_images;
    int32_t is_multiplane;
    uint64_t images[2];
    uint32_t formats[2];
    uint32_t layouts[2];
    uint64_t access[2];
    uint32_t queue_family[2];
    uint64_t sems[2];
    uint64_t sem_values[2];
} VitrailVkFrameLockInfo;

int32_t vitrail_vk_frame_lock_nv12(AVFrame *frame, VitrailVkFrameLockInfo *out) {
    if (!frame || !out || frame->format != AV_PIX_FMT_VULKAN || !frame->hw_frames_ctx) {
        return -1;
    }
    AVHWFramesContext *fc = (AVHWFramesContext *)frame->hw_frames_ctx->data;
    if (!fc || fc->sw_format != AV_PIX_FMT_NV12) {
        return -2;
    }
    AVVulkanFramesContext *vkfc = (AVVulkanFramesContext *)fc->hwctx;
    AVVkFrame *vkf = (AVVkFrame *)frame->data[0];
    if (!vkfc || !vkf || vkf->img[0] == VK_NULL_HANDLE) {
        return -3;
    }

    if (vkfc->lock_frame) {
        vkfc->lock_frame(fc, vkf);
    }

    memset(out, 0, sizeof(*out));
    out->sw_format = (int32_t)fc->sw_format;
    out->width = frame->width;
    out->height = frame->height;

    if (vkf->img[1] != VK_NULL_HANDLE) {
        out->num_images = 2;
        out->is_multiplane = 0;
    } else {
        out->num_images = 1;
        out->is_multiplane = 1;
    }

    for (int i = 0; i < out->num_images; i++) {
        out->images[i] = (uint64_t)vkf->img[i];
        out->formats[i] = (uint32_t)vkfc->format[i];
        out->layouts[i] = (uint32_t)vkf->layout[i];
        out->access[i] = (uint64_t)vkf->access[i];
        out->queue_family[i] = vkf->queue_family[i];
        out->sems[i] = (uint64_t)vkf->sem[i];
        out->sem_values[i] = vkf->sem_value[i];
    }
    return 0;
}

void vitrail_vk_frame_commit_and_unlock(
    AVFrame *frame,
    int32_t num_images,
    const uint32_t *new_layouts,
    const uint64_t *new_access,
    const uint64_t *new_sem_values,
    int32_t update_state
) {
    if (!frame || !frame->hw_frames_ctx) {
        return;
    }
    AVHWFramesContext *fc = (AVHWFramesContext *)frame->hw_frames_ctx->data;
    AVVulkanFramesContext *vkfc = fc ? (AVVulkanFramesContext *)fc->hwctx : NULL;
    AVVkFrame *vkf = (AVVkFrame *)frame->data[0];
    if (!fc || !vkfc || !vkf) {
        return;
    }

    if (update_state && new_layouts && new_access && new_sem_values) {
        int n = num_images > 2 ? 2 : num_images;
        for (int i = 0; i < n; i++) {
            vkf->layout[i] = (VkImageLayout)new_layouts[i];
            vkf->access[i] = (VkAccessFlagBits2)new_access[i];
            vkf->sem_value[i] = new_sem_values[i];
        }
    }

    if (vkfc->unlock_frame) {
        vkfc->unlock_frame(fc, vkf);
    }
}
