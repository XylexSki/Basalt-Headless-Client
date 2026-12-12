import net.minecraft.SharedConstants;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.core.Direction;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.shapes.VoxelShape;
import java.io.*;

public class Dump {
    public static void main(String[] a) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        PrintWriter out = new PrintWriter(new FileWriter(a[0]));
        int n = 0;
        for (BlockState s : Block.BLOCK_STATE_REGISTRY) {
            int id = Block.getId(s);
            boolean empty = !s.canOcclude() || !s.useShapeForLightOcclusion();
            StringBuilder sb = new StringBuilder();
            sb.append(id).append(' ').append(s.getLightEmission()).append(' ').append(s.getLightBlock()).append(' ').append(empty ? 1 : 0);
            if (!empty) {
                for (Direction d : Direction.values()) {
                    VoxelShape f = s.getFaceOcclusionShape(d);
                    sb.append(' ');
                    for (int j = 0; j < 16; j++) {
                        int row = 0;
                        for (int i = 0; i < 16; i++) {
                            double u = (i + 0.5) / 16.0, v = (j + 0.5) / 16.0;
                            boolean hit = false;
                            for (AABB b : f.toAabbs()) {
                                double bu0, bu1, bv0, bv1;
                                switch (d.getAxis()) {
                                    case X -> { bu0 = b.minY; bu1 = b.maxY; bv0 = b.minZ; bv1 = b.maxZ; }
                                    case Y -> { bu0 = b.minX; bu1 = b.maxX; bv0 = b.minZ; bv1 = b.maxZ; }
                                    default -> { bu0 = b.minX; bu1 = b.maxX; bv0 = b.minY; bv1 = b.maxY; }
                                }
                                if (u > bu0 && u < bu1 && v > bv0 && v < bv1) { hit = true; break; }
                            }
                            if (hit) row |= 1 << i;
                        }
                        sb.append(String.format("%04x", row));
                    }
                }
            }
            out.println(sb);
            n++;
        }
        out.close();
        System.out.println("states " + n);
    }
}
